//! Constraint solver for 2D sketches
//!
//! This module implements a geometric constraint solver using numerical methods.
//! The solver uses a combination of graph analysis and iterative numerical solving.
//!
//! # Algorithm
//!
//! 1. Build constraint graph
//! 2. Identify rigid clusters
//! 3. Order constraints by priority
//! 4. Solve using Newton-Raphson iteration
//! 5. Handle over/under-constrained cases
//!
//! Indexed access into Jacobian rows, residual vectors, and parameter arrays
//! is the canonical idiom for Newton-Raphson — all `arr[i]` sites are
//! bounds-guaranteed by the (n_params × n_constraints) system dimensions
//! established at solver entry. Matches the numerical-kernel pattern used in
//! nurbs.rs.
#![allow(clippy::indexing_slicing)]

use super::constraints::{ConstraintPriority, EntityRef};
use super::polyline2d::Polyline2d;
use super::spline2d::{BSpline2d, NurbsCurve2d, Spline2d};
use super::{
    Constraint, ConstraintId, ConstraintType, DimensionalConstraint, GeometricConstraint, Point2d,
    Tolerance2d, Vector2d,
};
use crate::math::tolerance::STRICT_TOLERANCE;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Solver status
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SolverStatus {
    /// Successfully solved all constraints
    Converged { iterations: usize, final_error: f64 },
    /// Failed to converge within iteration limit
    NotConverged { iterations: usize, final_error: f64 },
    /// System is over-constrained
    OverConstrained { conflicting_constraints: usize },
    /// System is under-constrained
    UnderConstrained { degrees_of_freedom: usize },
    /// Numerical instability detected
    Unstable,
}

/// Solver result
#[derive(Debug, Clone)]
pub struct SolverResult {
    /// Solver status
    pub status: SolverStatus,
    /// Updated entity positions
    pub entity_updates: HashMap<EntityRef, EntityUpdate>,
    /// Constraint violations
    pub violations: Vec<(ConstraintId, f64)>,
    /// Computation time in milliseconds
    pub solve_time_ms: f64,
}

/// Classification of every constraint in the solver after a numerical
/// diagnostic pass.
///
/// The Jacobian rows are processed in `constraints` order; each
/// constraint contributes one or more rows (see
/// `constraint_error_count`). A row is **independent** if its
/// component orthogonal to the span of previously processed rows
/// has norm above `STRICT_TOLERANCE`; otherwise it is **dependent**.
///
/// - A constraint is `redundant` when none of its rows are
///   independent **and** its post-solve residual is below the
///   solver's tolerance. The constraint duplicates information
///   already pinned by earlier constraints and can be safely
///   removed without changing the solution.
/// - A constraint is `conflicting` when none of its rows are
///   independent **and** its post-solve residual exceeds the
///   solver's tolerance. The constraint asks for something the
///   earlier (numerically prior) constraints make impossible — the
///   sketch is over-constrained at this row.
///
/// The classification is order-dependent: swapping the input
/// constraint order can shift which constraint of a redundant pair
/// is labelled redundant. The UI treats this as "this constraint
/// is part of a redundant/conflicting set"; pinpointing the global
/// minimum-cardinality MUS requires QuickXplain-style search
/// (deferred).
#[derive(Debug, Clone, Default)]
pub struct ConstraintDiagnosis {
    /// Constraints whose rows are linearly dependent on earlier rows
    /// and whose residual is within tolerance — safe to remove.
    pub redundant: Vec<ConstraintId>,
    /// Constraints whose rows are linearly dependent on earlier rows
    /// but whose residual exceeds tolerance — part of an
    /// inconsistent (over-constrained) subset.
    pub conflicts: Vec<ConstraintId>,
    /// Numerical rank of the Jacobian. `redundant.len() +
    /// conflicts.len() = num_rows - rank` (modulo duplicate rows
    /// from the same constraint).
    pub jacobian_rank: usize,
    /// Total number of residual rows analysed.
    pub jacobian_rows: usize,
    /// Rank of the Jacobian at a GENERIC configuration -- the rank the
    /// constraint system has almost everywhere, as opposed to
    /// `jacobian_rank`, which is its rank at the configuration the
    /// sketch is actually in.
    ///
    /// The two differ only when the current configuration is a
    /// measure-zero special case of the system: a circle tangent to
    /// the line whose distance pins it, a semicircular arc whose
    /// radius is stationary in its own sagitta (`R = h/2 + c^2/(8h)`,
    /// so `dR/dh = 1/2 - c^2/(8h^2)`, zero at `h = c/2`). At such a
    /// point the linearisation loses rank while the shape stays
    /// uniquely determined. Dependence is judged at generic position,
    /// so a constraint that is dependent only at THIS configuration is
    /// never reported redundant; `jacobian_rank < generic_rank` is
    /// what says the configuration is singular.
    pub generic_rank: usize,
    /// Number of block-diagonal blocks the rank scan ran over.
    ///
    /// The Jacobian of a sketch with several disconnected constraint
    /// components is block-diagonal: a constraint's residual depends
    /// only on its own entities' parameters, so its central-difference
    /// row is EXACTLY zero (`(e - e) / 2h`) in every column owned by a
    /// foreign component. Orthogonalising a row against a basis vector
    /// with disjoint support subtracts exactly nothing, so scanning the
    /// blocks separately returns bit-for-bit the same independence
    /// verdict as one whole-matrix scan while replacing an
    /// `O(rows^2 * cols)` pass with the sum of the blocks' own.
    ///
    /// `1` means the sketch is one connected component (or that the
    /// scan fell back to the whole matrix). Present so the block path
    /// is observable: a regression to the whole-matrix scan changes
    /// this number and nothing else.
    pub jacobian_blocks: usize,
    /// Per-block rank against parameter count, at the configuration
    /// the verdict was taken at (generic when one was sampled).
    /// `BlockRank::deficiency` is what decides whether a component is
    /// fully constrained -- see [`BlockRank`].
    pub block_ranks: Vec<BlockRank>,
}

impl ConstraintDiagnosis {
    /// Does the constraint system lose rank at the sketch's own
    /// configuration relative to a generic one?
    ///
    /// True means the shape may still be uniquely determined while the
    /// first-order system is singular here -- the reading that matters
    /// alongside a fully-constrained verdict.
    pub fn singular_configuration(&self) -> bool {
        self.generic_rank > self.jacobian_rank
    }
}

/// One free parameter of a solver, as
/// [`ConstraintSolver::ordered_free_params`] yields it: one Jacobian
/// column, one Newton delta entry, one generic-position displacement.
#[derive(Debug, Clone, Copy)]
struct FreeParameter {
    /// The entity that owns the parameter.
    entity: EntityRef,
    /// Position within that entity's `parameters` vector.
    index: usize,
    /// The parameter's value when the walk was taken.
    value: f64,
    /// The owning entity's [`EntityState::sequence`] -- the sort key,
    /// carried so the walk needs no second lookup and so a consumer can
    /// seed a reproducible displacement from it.
    sequence: u64,
}

/// One block of a block-diagonal Jacobian: the rows it owns and the
/// columns those rows can be non-zero in. Rows and columns are both
/// ascending, so a blocked scan visits rows in the same relative
/// order a whole-matrix scan would.
#[derive(Debug, Clone)]
struct JacobianBlock {
    rows: Vec<usize>,
    cols: Vec<usize>,
}

/// Entity-to-component and component-to-constraint indices for one
/// solver state, used to scope both differentiation and the rank scan.
#[derive(Debug, Clone)]
struct ComponentScopes {
    entity_component: HashMap<EntityRef, usize>,
    component_constraints: Vec<Vec<usize>>,
}

impl ComponentScopes {
    /// The constraint indices whose residuals can move when one of
    /// `entity`'s parameters moves.
    fn scope_of(&self, entity: &EntityRef) -> Option<&[usize]> {
        let index = self.entity_component.get(entity)?;
        self.component_constraints.get(*index).map(|v| v.as_slice())
    }
}

/// One block's rank against its own parameter count.
///
/// `columns - rank` is the block's DEFICIENCY: the number of
/// directions in its parameters that no independent constraint row
/// pins. It is the only honest reading of "is this component fully
/// constrained": a system can carry redundant equations (more rows
/// than parameters, some of them dependent) and still pin every
/// parameter, and counting flagged constraints instead of measuring
/// the deficiency mistakes the first for the second.
#[derive(Debug, Clone)]
pub struct BlockRank {
    /// The constraints whose rows this block owns, first-seen order.
    pub constraints: Vec<ConstraintId>,
    /// Free parameters this block's rows can act on.
    pub columns: usize,
    /// Independent rows found among this block's rows.
    pub rank: usize,
}

impl BlockRank {
    /// Parameters this block leaves unpinned.
    pub fn deficiency(&self) -> usize {
        self.columns.saturating_sub(self.rank)
    }
}

thread_local! {
    /// Rank-revealing Jacobian scans performed ON THIS THREAD since
    /// the last [`reset_rank_scan_count`].
    ///
    /// THREAD-LOCAL, not a global: the test harness runs tests in
    /// parallel threads inside one process, and a process-wide counter
    /// would have one test's scans landing in another's measurement.
    /// The scan itself is single-threaded (this module uses no rayon),
    /// so a thread-local count is exact for the thread that asked.
    static RANK_SCAN_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// Note that a rank scan just happened. One `fetch`-free `Cell` bump
/// against a scan that builds a Jacobian and Gram-Schmidts it: not
/// measurable, and it buys the only DETERMINISTIC way to assert that a
/// caller ranks the Jacobian once rather than twice.
fn note_rank_scan() {
    RANK_SCAN_COUNT.with(|c| c.set(c.get() + 1));
}

/// Rank scans performed on the calling thread since the last
/// [`reset_rank_scan_count`].
///
/// INSTRUMENTATION. `certify_sketch` builds a certificate whose DOF
/// snapshot must be the SAME analysis `analyze_dofs` returns - one
/// diagnosis, two readings - and the cost of getting that wrong is a
/// second scan of the whole Jacobian. That used to be guarded by a
/// wall-clock budget, which fails on a loaded machine and passes on a
/// fast one whatever the code does. This counts the thing the guard is
/// actually about.
///
/// A scan is counted when it is PERFORMED, including a perturbation
/// round whose result is later discarded as non-finite - the question
/// is what was paid for, not what was kept.
///
// gate: allow-ungated because this is test instrumentation with no
// production consumer by design; its consumer is
// `tests/sketch_dof_rank_scale.rs`. It is `pub` rather than
// `pub(crate)` or `#[cfg(test)]` because an integration test compiles
// against the lib WITHOUT `cfg(test)` and cannot see either.
pub fn rank_scan_count() -> usize {
    RANK_SCAN_COUNT.with(Cell::get)
}

/// Zero the calling thread's rank-scan counter.
///
// gate: allow-ungated because this is test instrumentation - see
// [`rank_scan_count`].
pub fn reset_rank_scan_count() {
    RANK_SCAN_COUNT.with(|c| c.set(0));
}

/// The result of one rank-revealing scan of a Jacobian.
#[derive(Debug, Clone)]
pub(crate) struct RankScan {
    /// Per row: did it contribute a new direction to its block's basis?
    pub row_independent: Vec<bool>,
    /// Numerical rank -- the sum of the blocks' basis sizes.
    pub rank: usize,
    /// Rows scanned.
    pub rows: usize,
    /// The constraint that owned each scanned row, in the row order
    /// the scan actually saw.
    ///
    /// Retained because a scan and its consumer can straddle a
    /// `solve()`, and `solve()` sorts `self.constraints` by priority
    /// IN PLACE. Re-deriving the owners afterwards pairs
    /// `row_independent[i]` with whatever constraint occupies row `i`
    /// in the NEW order -- which, on a mixed-priority sketch whose
    /// constraints emit different row counts, is a different
    /// constraint. That names the wrong constraint redundant, or
    /// silently names none at all.
    pub row_owners: Vec<ConstraintId>,
    /// Per-block rank against parameter count.
    pub block_ranks: Vec<BlockRank>,
}

impl RankScan {
    /// Blocks scanned.
    pub fn blocks(&self) -> usize {
        self.block_ranks.len()
    }
}

impl RankScan {
    /// Is any row linearly dependent on the rows before it?
    ///
    /// `rank == rows` (NOT `rank == free DOFs`) is the question that
    /// decides whether there is anything to classify: a point with two
    /// `XCoordinate` constraints has 2 rows and rank 1, so it has a
    /// dependent row even though its rank is also below its 2 free
    /// DOFs; a fully dimensioned 300-constraint plate has 300 rows and
    /// rank 300, so there is nothing to diagnose and no reason to pay
    /// for a solve.
    pub fn has_dependent_rows(&self) -> bool {
        self.rank < self.rows
    }
}

/// A rank scan at the sketch's configuration, plus (when the first
/// scan found a dependent row) a scan at a generic configuration.
///
/// `generic` is `None` when every row was independent where the sketch
/// stands: a full-rank system cannot gain rank under perturbation, so
/// the generic rank equals the actual one and there is nothing to
/// classify. Skipping the perturbation there is what keeps the common
/// case cheap.
#[derive(Debug, Clone)]
pub(crate) struct RankProfile {
    actual: RankScan,
    /// The generic-position scan, when one was taken and usable.
    ///
    /// `None` covers two cases, and both are conservative in the same
    /// direction: no perturbation was needed (the actual scan was
    /// already full row rank), or every perturbation round produced a
    /// non-finite Jacobian and was thrown away. Falling back to the
    /// actual scan can only UNDER-report singularity -- it never
    /// invents one -- and the fallback is visible in the result as
    /// `generic_rank == jacobian_rank`.
    generic: Option<RankScan>,
}

impl RankProfile {
    /// The scan whose per-row flags decide dependence -- the generic
    /// one when it was run, otherwise the actual one.
    fn dependence(&self) -> &RankScan {
        self.generic.as_ref().unwrap_or(&self.actual)
    }

    /// Rank at the sketch's own configuration.
    pub fn actual_rank(&self) -> usize {
        self.actual.rank
    }

    /// Rank at a generic configuration.
    pub fn generic_rank(&self) -> usize {
        self.generic.as_ref().map_or(self.actual.rank, |g| g.rank)
    }

    /// Is there a generically dependent row to classify? False means
    /// `redundant` and `conflicts` are both empty whatever the
    /// residuals say, so a caller need not solve to find out.
    pub fn has_dependent_rows(&self) -> bool {
        self.dependence().has_dependent_rows()
    }
}

/// Restores a solver's free parameters to the values it captured, on
/// drop.
///
/// The generic-position scan displaces every free parameter, builds a
/// Jacobian and puts them back. Putting them back in a `Drop` rather
/// than at the end of the function means an unwind between the two
/// cannot leave the solver holding displaced geometry that a later
/// call would silently read as the sketch's own.
struct ParameterRestore<'a> {
    solver: &'a ConstraintSolver,
    saved: Vec<FreeParameter>,
}

impl Drop for ParameterRestore<'_> {
    fn drop(&mut self) {
        for param in &self.saved {
            self.solver
                .perturb_parameter(&param.entity, param.index, param.value);
        }
    }
}

/// SplitMix64 -- a deterministic, toolchain-independent bit mixer.
/// Used to give every free parameter its own reproducible
/// displacement; `DefaultHasher` is explicitly not stable across Rust
/// releases and would make "deterministic" mean "until the next
/// toolchain bump".
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The seed a free parameter's generic-position displacement is drawn
/// from.
///
/// Keyed on the owning entity's [`EntityState::sequence`] -- its
/// insertion order within the solver -- so two processes that build
/// the same sketch in the same order displace it identically. It used
/// to be keyed on [`entity_seed`], the entity's random v4 uuid folded
/// to 64 bits, which is stable across processes only for a PERSISTED
/// sketch whose ids are loaded rather than minted. That scoping was
/// the whole gap: `perturbed_rank_scan` runs exactly when the first
/// scan found a dependent row, i.e. on every sketch the certificate
/// actually has something to diagnose, so the generic-position verdict
/// on those sketches was drawn from a different point in every process.
///
/// A state that never entered a solver through
/// [`ConstraintSolver::add_entity`] carries
/// [`UNSEQUENCED_ENTITY_STATE`] and falls back to the uuid. Two such
/// states would otherwise share a seed and receive CORRELATED
/// displacements, which is the one way this function could understate
/// a rank; the fallback keeps them independent at the cost of the
/// cross-process guarantee, which such a state never had. No path in
/// this crate produces one -- every solver is filled by `add_entity`
/// or by clones of states that were.
fn parameter_seed(param: &FreeParameter) -> u64 {
    if param.sequence == UNSEQUENCED_ENTITY_STATE {
        entity_seed(&param.entity)
    } else {
        splitmix64(param.sequence)
    }
}

/// The uuid behind an entity reference, folded to 64 bits.
///
/// Stable across processes and toolchains (`DefaultHasher` is neither),
/// but only for a PERSISTED sketch -- one whose entity uuids are loaded
/// rather than minted. The fallback half of [`parameter_seed`]; see
/// there for why it is no longer the primary key.
fn entity_seed(entity: &EntityRef) -> u64 {
    let raw: u128 = match entity {
        EntityRef::Point(id) => id.0.as_u128(),
        EntityRef::Line(id) => id.0.as_u128(),
        EntityRef::Arc(id) => id.0.as_u128(),
        EntityRef::Circle(id) => id.0.as_u128(),
        EntityRef::Rectangle(id) => id.0.as_u128(),
        EntityRef::Ellipse(id) => id.0.as_u128(),
        EntityRef::Spline(id) => id.0.as_u128(),
        EntityRef::Polyline(id) => id.0.as_u128(),
    };
    ((raw >> 64) as u64) ^ (raw as u64)
}

/// Size of the generic-position displacement, as
/// `GENERIC_PERTURBATION * (1 + |value|)`.
///
/// Large enough that a first-order-stationary derivative reappears
/// well clear of the rank threshold (a semicircular cap of chord 10
/// perturbed by 1e-3 has `dR/dh` of order 2e-4, six orders above the
/// 1e-9 floor), small enough that no ordinary sketch is displaced into
/// a different configuration.
///
/// The `1 +` makes it ABSOLUTE-FLOORED, not extent-scaled: a parameter
/// at 0 still moves by 1e-3, and one at 1000 moves by ~1. It is scaled
/// to the PARAMETER, never to the sketch's overall extent, so a sketch
/// modelled in micrometres gets the same 1e-3 floor as one modelled in
/// metres. That floor is what keeps the displaced derivative clear of
/// finite-difference noise; if a future sketch works at a scale where
/// 1e-3 is itself a large move, this constant is the knob.
const GENERIC_PERTURBATION: f64 = 1e-3;

/// Perturbation rounds attempted for the generic-position rank. Two
/// independent draws, best rank wins: one draw is generic with
/// probability one, but a second costs little and removes the
/// possibility that a single unlucky draw understates the rank.
const GENERIC_PERTURBATION_ROUNDS: u64 = 2;

/// Run modified Gram-Schmidt over each block independently.
///
/// Splitting the scan is an identity, not an approximation -- see
/// [`ConstraintDiagnosis::jacobian_blocks`]. Passing a single block
/// covering every row and column reproduces the whole-matrix scan
/// exactly, which is how the equivalence is tested.
fn scan_blocks(
    jacobian: &[Vec<f64>],
    n_cols: usize,
    blocks: &[JacobianBlock],
    row_owners: &[ConstraintId],
) -> RankScan {
    let rows = jacobian.len();
    let mut row_independent = vec![false; rows];
    let mut rank = 0usize;
    let mut block_ranks: Vec<BlockRank> = Vec::with_capacity(blocks.len());
    for block in blocks {
        let mut basis: Vec<Vec<f64>> = Vec::new();
        let mut owners: Vec<ConstraintId> = Vec::new();
        for &i in &block.rows {
            if let Some(&owner) = row_owners.get(i) {
                if !owners.contains(&owner) {
                    owners.push(owner);
                }
            }
            let Some(row) = jacobian.get(i) else {
                continue;
            };
            if row.len() != n_cols {
                // Defensive: jagged rows shouldn't happen because
                // `compute_jacobian` allocates a uniform matrix, but
                // we degrade gracefully rather than panic.
                continue;
            }
            // Project out the span of the existing basis.
            let mut residual: Vec<f64> = block.cols.iter().map(|&c| row[c]).collect();
            for b in &basis {
                let dot: f64 = residual.iter().zip(b.iter()).map(|(r, v)| r * v).sum();
                for (rk, vk) in residual.iter_mut().zip(b.iter()) {
                    *rk -= dot * vk;
                }
            }
            let norm: f64 = residual.iter().map(|x| x * x).sum::<f64>().sqrt();
            let row_norm: f64 = block
                .cols
                .iter()
                .map(|&c| row[c] * row[c])
                .sum::<f64>()
                .sqrt();
            let scale = row_norm.max(1.0);
            if norm > STRICT_TOLERANCE.distance() * scale {
                // Independent -- normalise and add to the basis.
                for rk in residual.iter_mut() {
                    *rk /= norm;
                }
                basis.push(residual);
                row_independent[i] = true;
            }
        }
        rank += basis.len();
        block_ranks.push(BlockRank {
            constraints: owners,
            columns: block.cols.len(),
            rank: basis.len(),
        });
    }
    RankScan {
        row_independent,
        rank,
        rows,
        row_owners: row_owners.to_vec(),
        block_ranks,
    }
}

/// Structural participation diagnostics for the most recent
/// [`ConstraintSolver::solve`] call (SKETCH-DCM #45 Slice 3).
///
/// The DR-plan contract requires drag re-solve scoping to be
/// observable *structurally* — "only the affected cluster chain
/// re-solves" must be assertable from counters, not inferred from
/// wall-clock. A "Newton run" here is any invocation of the damped
/// Newton core: the whole-system loop, one per-component loop, one
/// per-plan-step mini solve, or one cluster placement solve. A run
/// **participates** when it executes at least one iteration (a run
/// whose residual is already under tolerance exits before touching
/// the Jacobian and moves nothing).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SolveStats {
    /// Newton runs that executed ≥ 1 iteration.
    pub newton_runs_iterated: usize,
    /// Total free parameters across those runs — the participation
    /// measure. A solve that only had to move one 2-DOF point in a
    /// 100-parameter sketch reports 2 here, not 100.
    pub iterated_params: usize,
    /// Components solved through a completed DR-plan (Slice 3).
    pub planned_components: usize,
    /// Components solved by whole-component dense Newton — either
    /// because no complete DR-plan exists for them or because a plan
    /// failed verification and fell back.
    pub dense_components: usize,
    /// Plan executions that failed post-execution verification and
    /// were re-solved dense from the pre-plan state.
    pub plan_fallbacks: usize,
}

/// One connected component's structural constrainment probe
/// (SKETCH-DCM #45 Slice 4) — see
/// [`ConstraintSolver::component_probes`].
#[derive(Debug, Clone)]
pub(crate) struct ComponentProbe {
    /// Ids of the constraints owned by this component, in the
    /// solver's current constraint order. (The component's entities
    /// are carried per-entity inside `facts`.)
    pub constraint_ids: Vec<ConstraintId>,
    /// True when [`super::dr_plan::plan_component`] produces a
    /// complete DR-plan for the component.
    pub complete_plan: bool,
    /// `PlaceCluster` steps the discovery produced.
    pub cluster_count: usize,
    /// Per-entity constrainment facts, ascending by entity.
    pub facts: Vec<super::dr_plan::EntityConstrainmentFact>,
}

/// Entity position/parameter update
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum EntityUpdate {
    /// Updated point position
    Point(Point2d),
    /// Updated line parameters (point on line, direction)
    Line(Point2d, Vector2d),
    /// Updated arc parameters (center, radius, start_angle, end_angle)
    Arc(Point2d, f64, f64, f64),
    /// Updated circle parameters (center, radius)
    Circle(Point2d, f64),
    /// Updated rectangle parameters (center, width, height, rotation)
    Rectangle(Point2d, f64, f64, f64),
    /// Updated ellipse parameters (center, semi_major, semi_minor, rotation)
    Ellipse(Point2d, f64, f64, f64),
    /// Raw parameter vector for entities with variable degree of freedom
    /// (splines, polylines). Layout is entity-specific and matches the
    /// solver's internal `EntityState::parameters` order: for a spline,
    /// pairs of (x, y) per control point; for a polyline, pairs of (x, y)
    /// per vertex.
    Parameters(Vec<f64>),
}

/// Constraint solver
pub struct ConstraintSolver {
    /// Maximum iterations
    max_iterations: usize,
    /// Convergence tolerance
    tolerance: f64,
    /// Damping factor for Newton-Raphson
    damping_factor: f64,
    /// Entity positions/parameters
    entity_state: Arc<DashMap<EntityRef, EntityState>>,
    /// Active constraints
    constraints: Vec<Constraint>,
    /// Constraint dependencies
    dependency_graph: HashMap<ConstraintId, HashSet<EntityRef>>,
    /// SKETCH-DCM #45 Slice 2: when `true` (the default), `solve`
    /// splits the constraint graph into connected components and runs
    /// the Newton core per component (see [`Self::run_newton_decomposed`]).
    /// Disable via [`Self::set_decomposition_enabled`] to force the
    /// pre-slice one-big-system path — a diagnostics/benchmark switch
    /// (the `sketch_solver` bench uses it for its dense baseline), not
    /// a correctness knob: both paths must produce equivalent residual
    /// verdicts.
    decomposition_enabled: bool,
    /// SKETCH-DCM #45 Slice 3: when `true` (the default), each
    /// connected component is first offered to the rigid-cluster
    /// DR-planner (`dr_plan`); components the planner cannot fully
    /// decompose — and planned components that fail post-execution
    /// verification — solve through the existing whole-component
    /// Newton core exactly as before. Disable via
    /// [`Self::set_dr_plan_enabled`] for a Slice-2 baseline
    /// (component split without cluster planning).
    dr_plan_enabled: bool,
    /// Participation diagnostics for the most recent [`Self::solve`]
    /// call. See [`SolveStats`].
    last_stats: SolveStats,
    /// Next value [`Self::add_entity`] stamps onto an
    /// [`EntityState::sequence`] (Task 48).
    ///
    /// Starts at 1 so [`UNSEQUENCED_ENTITY_STATE`] is unreachable by
    /// assignment, and is NEVER rewound: re-adding an entity takes a
    /// fresh value rather than inheriting the retired one, so no later
    /// entity can slip into an earlier one's place in the column
    /// order. An `Arc<AtomicU64>` rather than a plain field because
    /// `add_entity` takes `&self` -- the whole solver is built through
    /// shared references.
    next_entity_sequence: Arc<AtomicU64>,
}

/// Levenberg-Marquardt damping (see `run_newton`; the update rule
/// follows SolidCraft's `lm_compute`, MIT OR Apache-2.0). λ divides by 3
/// after a kept step (never below `LM_MIN_LAMBDA`), multiplies by 4
/// after a refused one, and an iteration gives up past `LM_MAX_LAMBDA`
/// or after `LM_MAX_ATTEMPTS` tries. `LM_DIAGONAL_FLOOR` keeps the
/// damped matrix positive definite when λ has shrunk to its floor.
///
/// The run STARTS at `LM_INITIAL_SCALE` times the mean diagonal of the
/// first normal matrix -- nearly a Gauss-Newton step, measured against
/// the system's own scale. SolidCraft starts at an absolute 1e-3, which
/// suits its mm-only rows; here an angle between metre-long lines has
/// rows near 1e-6 in `JᵀJ`, and an absolute 1e-3 spent 50 iterations
/// shrinking λ past them where the old fixed step took 36. A step that
/// does not help is refused and λ climbs 4× per try, so starting low
/// costs a few rejected tries where a full step is wrong.
const LM_INITIAL_SCALE: f64 = 1e-9;
const LM_MIN_LAMBDA: f64 = 1e-12;
const LM_MAX_LAMBDA: f64 = 1e12;
const LM_MAX_ATTEMPTS: usize = 30;
const LM_DIAGONAL_FLOOR: f64 = 1e-12;

/// `JᵀW²J` and `−JᵀW²e` restricted to the involved columns.
struct NormalEquations {
    /// The Jacobian columns some residual row touches, ascending.
    involved: Vec<usize>,
    /// `JᵀW²J` over `involved`.
    a: Vec<Vec<f64>>,
    /// `−JᵀW²e` over `involved`.
    rhs: Vec<f64>,
}

/// Euclidean norm of the residual vector (the convergence measure).
fn l2(errors: &[f64]) -> f64 {
    errors.iter().map(|e| e * e).sum::<f64>().sqrt()
}

/// The objective the weighted normal equations minimise, `Σ (w·e)²`:
/// what an LM step must reduce to be kept. Rows past the weight list
/// weigh 1, as in the normal equations.
fn weighted_cost(errors: &[f64], weights: &[f64]) -> f64 {
    errors
        .iter()
        .enumerate()
        .map(|(k, e)| {
            let w = weights.get(k).copied().unwrap_or(1.0);
            (w * e) * (w * e)
        })
        .sum()
}

/// Outcome of one run of the damped Newton-Raphson core (whole-system
/// or aggregated across components).
struct NewtonOutcome {
    /// Iterations executed. For the decomposed path this is the MAX
    /// over components — the depth of the longest Newton run, which is
    /// what the count means for latency (components are independent).
    iterations: usize,
    /// `‖residual‖₂` over the FULL constraint set at exit — measured
    /// identically in both paths.
    final_error: f64,
    /// True when a residual went non-finite (any component): the
    /// configuration cannot be evaluated, so nothing it produced may be
    /// trusted. A step the damped solve cannot improve on is NOT this:
    /// it ends the run with the error it reached, reported as not
    /// converged.
    unstable: bool,
}

/// Outcome of offering one component to the DR-planner
/// (SKETCH-DCM #45 Slice 3). See [`ConstraintSolver::run_plan`].
enum PlanAttempt {
    /// No complete plan exists; entity states untouched.
    NoPlan,
    /// A plan executed but failed verification (or hit a numerical
    /// anomaly); entity states restored to the pre-plan snapshot.
    Fallback,
    /// Verified success; entity states hold the solution.
    Executed(PlanRunStats),
}

/// Participation tally of one executed DR-plan.
#[derive(Default)]
struct PlanRunStats {
    /// Steps whose Newton run executed ≥ 1 iteration.
    newton_runs_iterated: usize,
    /// Free parameters across those steps.
    iterated_params: usize,
    /// Max iterations over the plan's steps — the latency-relevant
    /// depth, mirroring `NewtonOutcome::iterations` semantics.
    max_iterations: usize,
}

/// One executed plan step's tally.
struct StepRun {
    iterations: usize,
    params: usize,
}

/// Structural metadata for a spline entity that cannot vary during
/// Newton–Raphson.
///
/// Knots, degree, and (when present) per-control-point weights are
/// pinned across solves: changing any of them is a structural edit
/// (knot refinement, degree elevation, rationality change) rather
/// than a constraint solve, and the solver has no continuous
/// gradient with respect to them. The control points themselves
/// live inside [`EntityState::parameters`] as a flat
/// `[cp0.x, cp0.y, cp1.x, cp1.y, …]` layout (2n entries for n control
/// points) regardless of whether the spline is rational.
///
/// Reconstruct the curve from a parameter vector + metadata pair via
/// [`ConstraintSolver::get_bspline2d`] (when `weights == None`) or
/// [`ConstraintSolver::get_nurbs_curve2d`] (when `weights == Some`).
#[derive(Debug, Clone)]
pub struct SplineMetadata {
    /// Polynomial degree of the spline (order = degree + 1).
    pub degree: usize,
    /// Knot vector (length = control_point_count + degree + 1).
    pub knots: Vec<f64>,
    /// Per-control-point weights. `None` = non-rational B-Spline;
    /// `Some(ws)` (with `ws.len() == control_point_count`) = NURBS.
    /// Weights are pinned because they alter the curve's rational
    /// denominator — varying them is a structural edit, not a
    /// constraint solve. If a user surface ever needs free-weight
    /// solving, the 3n parameter layout from the spline2d module doc
    /// is the natural extension and lands as a follow-up slice.
    pub weights: Option<Vec<f64>>,
}

/// Structural metadata for a polyline entity that cannot vary during
/// Newton–Raphson.
///
/// The `is_closed` flag pins the polyline's topology — flipping it
/// is a structural edit (adding or removing the wrap-around segment),
/// not a constraint solve. Vertex coordinates themselves live inside
/// [`EntityState::parameters`] as a flat `[v0.x, v0.y, v1.x, v1.y, …]`
/// layout (2n entries for n vertices).
///
/// Reconstruct the polyline from a parameter vector + metadata pair
/// via [`ConstraintSolver::get_polyline2d`].
#[derive(Debug, Clone)]
pub struct PolylineMetadata {
    /// Whether the polyline wraps the last vertex back to the first.
    /// Pinned across solves — a closed polyline stays closed.
    pub is_closed: bool,
}

/// Solver state for a single sketch entity.
///
/// Stores the entity's parameter vector together with a per-parameter
/// fixed-mask used by the Newton–Raphson solver. Construct one via
/// [`EntityState::point`], [`EntityState::line`], [`EntityState::circle`],
/// [`EntityState::arc`], [`EntityState::rectangle`],
/// [`EntityState::ellipse`], [`EntityState::spline_bspline`],
/// [`EntityState::spline_nurbs`], or [`EntityState::polyline`] and
/// register it with [`ConstraintSolver::add_entity`].
#[derive(Debug, Clone)]
pub struct EntityState {
    /// Current parameters (position, angles, etc.)
    parameters: Vec<f64>,
    /// Fixed parameters (indices that cannot change)
    fixed_mask: Vec<bool>,
    /// Structural metadata when this state describes a spline; `None`
    /// for every other entity kind. Carried inside `EntityState` so
    /// the solver can reconstruct a [`BSpline2d`] from the parameter
    /// vector without reaching back into the sketch.
    spline: Option<SplineMetadata>,
    /// Structural metadata when this state describes a polyline; `None`
    /// for every other entity kind. Carried inside `EntityState` so
    /// the solver can reconstruct a [`Polyline2d`] from the parameter
    /// vector without reaching back into the sketch. Mutually
    /// exclusive with [`Self::spline`] in practice (each constructor
    /// sets at most one), but the struct does not enforce that — the
    /// invariant is held by the constructor surface.
    polyline: Option<PolylineMetadata>,
    /// SHARED-VARIABLE MODEL (SKETCH-DCM A.2): when `Some((start, end))`,
    /// this entity is a segment line DERIVED from two point entities.
    /// It owns NO parameters of its own (`parameters` is empty, so the
    /// Jacobian sees zero columns from it); every geometric accessor
    /// (`get_line_point` / `get_line_direction` / `get_line_end` /
    /// `get_line_length`) computes from the endpoint points' live
    /// state. This is the D-Cubed-style coupling that makes a
    /// Horizontal constraint on a line and a Distance constraint on
    /// its endpoints pull on the SAME unknowns — previously lines
    /// carried a private (point, direction) copy, so solved sketches
    /// came apart (lines detached from their points) and DOF counts
    /// were inflated by 4 per line.
    derived_segment: Option<(EntityRef, EntityRef)>,
    /// SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 1): when
    /// `Some((start, end))`, this entity is an ARC derived from two
    /// endpoint point entities. It owns exactly ONE parameter — see
    /// [`EntityState::arc_between`] for the parameterization and the
    /// rationale behind it. Every geometric accessor
    /// (`get_circle_center` / `get_circle_radius` / `get_arc_angles` /
    /// `get_point_position`) computes from the endpoint points' live
    /// state plus that parameter, so a `Radius` dimension on the arc
    /// and a `Distance` on its endpoints differentiate against the
    /// SAME unknowns — the line coupling above, extended to arcs.
    derived_arc_endpoints: Option<(EntityRef, EntityRef)>,
    /// SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 1): when `Some`,
    /// this circle/arc entity's CENTER is the referenced point
    /// entity. The center coordinates are NOT in `parameters`
    /// (circle: `[radius]`; arc: `[radius, start_angle, end_angle]`)
    /// — they live in the point, once, so entities referencing the
    /// same point are concentric by construction and the DOF count
    /// cannot double-book the center. Mutually exclusive with
    /// [`Self::derived_arc_endpoints`]: the constructor surface only
    /// offers one at a time (honouring both simultaneously would need
    /// an implicit equidistance residual — refused rather than faked,
    /// see the `ParametricArc2d::center_point` doc).
    derived_center: Option<EntityRef>,
    /// SHARED-VARIABLE MODEL (SKETCH-DCM #45 Slice 7 — biomimicry):
    /// when `Some`, this SPLINE entity's control points ARE the
    /// referenced point entities, in control-polygon order. It owns
    /// NO parameters of its own (`parameters` is empty — zero Jacobian
    /// columns); curve reconstruction reads every control point from
    /// the points' live state, so a `PointOnCurve` residual on the
    /// spline and a `Distance` on a control point differentiate
    /// against the SAME unknowns. Degree/knots/weights stay pinned in
    /// [`Self::spline`] exactly as for parameter-carrying splines.
    derived_spline_cps: Option<Vec<EntityRef>>,
    /// Traversal orientation bit for ARC entities (SKETCH-DCM #45
    /// Slice 7): `true` = the arc sweeps start→end counter-clockwise.
    /// Structural metadata, never a solver parameter (discrete);
    /// needed by the continuity evaluators to compute
    /// TRAVERSAL-SIGNED curvature (an unsigned 1/r cannot distinguish
    /// an S-join's inflection from a genuine G2 join). Defaults to
    /// `true`; `populate_solver` stamps the sketch entity's actual
    /// bit via [`EntityState::with_arc_ccw`]. Meaningless for
    /// non-arc kinds.
    arc_ccw: bool,
    /// Insertion order of this entity within its owning solver
    /// (Task 48) -- the key every walk over the solver's entity map
    /// sorts by, and therefore the order of the Jacobian's COLUMNS.
    ///
    /// Stamped by [`ConstraintSolver::add_entity`] and by nothing
    /// else. A state RIDES its sequence into a sub-solver: every
    /// component solve, DR-plan step and probe copies parent states in
    /// with a direct map insert rather than `add_entity`, so a
    /// sub-solver's ordered walk reproduces the parent's relative
    /// order without a counter of its own. That is why the sequence
    /// lives in the state instead of a side map on the solver, and it
    /// is also why the two paths cannot collide: a solver is filled
    /// EITHER by `add_entity` (stamping 1..n) OR by parent clones
    /// (carrying the parent's already-distinct values), never both.
    ///
    /// [`UNSEQUENCED_ENTITY_STATE`] on every constructor -- a freshly
    /// built state has no order until a solver gives it one.
    sequence: u64,
}

/// The sequence of an [`EntityState`] that never entered a solver
/// through [`ConstraintSolver::add_entity`].
///
/// Zero, and unreachable by assignment: the solver's counter starts at
/// 1 and is never rewound. It is the value every `EntityState`
/// constructor leaves behind, so a state examined before registration
/// reports "no order yet" rather than claiming position zero.
const UNSEQUENCED_ENTITY_STATE: u64 = 0;

/// Decode the flat `[x0, y0, x1, y1, …]` spline-control-point pack
/// from an `EntityState::parameters` slice. Returns `None` if the
/// length is not even (the slice is malformed and the caller should
/// degrade to a zero residual rather than panic). Shared by
/// `get_bspline2d` and `get_nurbs_curve2d` because both share the
/// same 2n parameter layout — weights live in metadata, not in the
/// solved parameter vector.
fn control_points_from_parameters(parameters: &[f64]) -> Option<Vec<Point2d>> {
    if parameters.len() % 2 != 0 {
        return None;
    }
    let cp_count = parameters.len() / 2;
    let mut control_points = Vec::with_capacity(cp_count);
    for i in 0..cp_count {
        let base = i * 2;
        control_points.push(Point2d::new(parameters[base], parameters[base + 1]));
    }
    Some(control_points)
}

/// Normalize an angle to `[0, 2π)` — the convention `Arc2d` stores
/// its `start_angle` / `end_angle` in. Used when deriving arc angles
/// from shared endpoint points (`atan2` returns `(−π, π]`).
fn normalize_angle_2pi(angle: f64) -> f64 {
    let two_pi = 2.0 * std::f64::consts::PI;
    let normalized = angle.rem_euclid(two_pi);
    // rem_euclid can return exactly 2π for tiny negative inputs due
    // to rounding; fold it back to 0.
    if normalized >= two_pi {
        0.0
    } else {
        normalized
    }
}

/// Irreducible residual emitted for a constraint the solver recognises
/// but cannot yet enforce with a real equation (e.g. `MinDistance`,
/// `MomentOfInertia`, `MultiTangent`). It is a fixed, non-zero value with
/// an all-zero Jacobian row (the residual does not depend on any
/// parameter), so:
/// - the Newton step is unaffected (the row contributes nothing to
///   `Jᵀ·J` or `Jᵀ·e`), leaving the enforceable constraints to solve
///   normally, and
/// - the residual norm can never fall below tolerance, so the solver
///   reports `NotConverged`/violation rather than silently claiming a
///   solve for a constraint it is ignoring.
///
/// The magnitude (1.0) is deliberately above both the solver tolerance
/// and `CONFLICT_RESIDUAL_THRESHOLD` in the sketch bridge so the
/// unsupported constraint surfaces as a genuine conflict end-to-end.
/// Paired with `degrees_of_freedom_removed() == 0` for the same kinds
/// (see `constraints.rs`), the constraint neither fakes DOF accounting
/// nor fakes a satisfied residual — the self-cert lie is closed.
const UNSUPPORTED_CONSTRAINT_RESIDUAL: f64 = 1.0;

impl ConstraintSolver {
    /// Create a new constraint solver
    pub fn new() -> Self {
        Self {
            max_iterations: 100,
            tolerance: 1e-10,
            damping_factor: 0.5,
            entity_state: Arc::new(DashMap::new()),
            constraints: Vec::new(),
            dependency_graph: HashMap::new(),
            decomposition_enabled: true,
            dr_plan_enabled: true,
            last_stats: SolveStats::default(),
            next_entity_sequence: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Set maximum iterations
    pub fn set_max_iterations(&mut self, max_iterations: usize) {
        self.max_iterations = max_iterations;
    }

    /// Set convergence tolerance
    pub fn set_tolerance(&mut self, tolerance: f64) {
        self.tolerance = tolerance;
    }

    /// Set the Newton-Raphson damping factor.
    ///
    /// Each iteration applies `delta * damping_factor` to the entity
    /// parameters rather than the full Newton step. Values in `(0, 1]`
    /// are accepted; out-of-range inputs are clamped (≤ 0 maps to a
    /// tiny positive value, > 1 saturates at 1.0) so a misconfigured
    /// caller cannot stall the solver or drive it unstable. Callers
    /// that want strict validation should reject out-of-range inputs
    /// at their own layer (the sketch bridge in `sketch_solver.rs`
    /// does this).
    pub fn set_damping_factor(&mut self, damping_factor: f64) {
        self.damping_factor = damping_factor.clamp(f64::MIN_POSITIVE, 1.0);
    }

    /// Current damping factor (for diagnostics / tests).
    pub fn damping_factor(&self) -> f64 {
        self.damping_factor
    }

    /// Enable/disable connected-component decomposition (SKETCH-DCM
    /// #45 Slice 2). ON by default. Turning it off forces the
    /// pre-slice one-big-system Newton path — useful as a dense
    /// baseline for benchmarks and for mutation-testing the
    /// decomposition itself; residual verdicts must be equivalent
    /// either way (the gate pins this).
    pub fn set_decomposition_enabled(&mut self, enabled: bool) {
        self.decomposition_enabled = enabled;
    }

    /// Whether connected-component decomposition is active.
    pub fn decomposition_enabled(&self) -> bool {
        self.decomposition_enabled
    }

    /// Enable/disable the rigid-cluster DR-plan (SKETCH-DCM #45
    /// Slice 3). ON by default. Turning it off forces every component
    /// through the Slice-2 whole-component Newton path — a
    /// baseline/mutation-testing switch, not a correctness knob:
    /// residual verdicts must be equivalent either way. Has no effect
    /// while decomposition itself is disabled.
    pub fn set_dr_plan_enabled(&mut self, enabled: bool) {
        self.dr_plan_enabled = enabled;
    }

    /// Whether the rigid-cluster DR-plan is active.
    pub fn dr_plan_enabled(&self) -> bool {
        self.dr_plan_enabled
    }

    /// Participation diagnostics for the most recent [`Self::solve`]
    /// call. Zeroed at the start of every solve; a solver that has
    /// never solved reports all-zero stats.
    pub fn last_stats(&self) -> SolveStats {
        self.last_stats
    }

    /// Add an entity to the solver, stamping it with the next
    /// insertion sequence.
    ///
    /// The sequence is what orders this solver's Jacobian columns (see
    /// the private `ordered_free_params`, the single walk every column
    /// consumer shares), and this method is its SOLE
    /// assigner: whatever `initial_state` arrived carrying is
    /// overwritten, so a state cloned out of another solver cannot
    /// displace an entity already registered here.
    pub fn add_entity(&self, entity: EntityRef, mut initial_state: EntityState) {
        initial_state.sequence = self.next_entity_sequence.fetch_add(1, Ordering::Relaxed);
        self.entity_state.insert(entity, initial_state);
    }

    /// Add constraints to solve
    pub fn set_constraints(&mut self, constraints: Vec<Constraint>) {
        self.constraints = constraints;
        self.build_dependency_graph();
    }

    /// Build constraint dependency graph
    fn build_dependency_graph(&mut self) {
        self.dependency_graph.clear();

        for constraint in &self.constraints {
            let entities: HashSet<EntityRef> = constraint.entities.iter().cloned().collect();
            self.dependency_graph.insert(constraint.id, entities);
        }
    }

    /// Solve the constraint system.
    ///
    /// Strategy: capture the DOF verdict from `check_constraint_count`
    /// but do **not** early-bail on over/under-constrained systems —
    /// Newton-Raphson still runs and `solve_linear_system` uses
    /// Tikhonov regularisation (J^T·J + λI) so a rank-deficient
    /// Jacobian still produces a well-defined minimum-norm step.
    /// This lets us drive a free point onto e.g. its required
    /// distance circle even when the system has a remaining rotational
    /// DOF, while still surfacing the DOF verdict to the caller.
    ///
    /// Final status precedence:
    /// 1. `Unstable` if linear solve never produced a step.
    /// 2. Residual above tolerance: `OverConstrained` when the count
    ///    has more rows than parameters (dependent rows that cannot all
    ///    hold — a real conflict), otherwise `NotConverged`. A count
    ///    verdict never stands in for a solve that did not converge
    ///    (SK-C4): an under-constrained count over a diverged solve
    ///    used to report `UnderConstrained`, which callers read as
    ///    "solved, with freedom left".
    /// 3. Residual within tolerance: the captured count verdict
    ///    (`OverConstrained` / `UnderConstrained`) when present,
    ///    otherwise `Converged`. This is still a COUNT; the sketch
    ///    bridge (`sketch_solver::solve*`) replaces it with the
    ///    Jacobian-rank verdict, which also sees a DOF removed twice.
    pub fn solve(&mut self) -> SolverResult {
        let start_time = std::time::Instant::now();
        self.last_stats = SolveStats::default();

        // Capture but do not act on the DOF verdict — it is folded
        // into the final status after Newton-Raphson runs. The count
        // is GLOBAL in both solve paths: the external verdict must be
        // indistinguishable whether or not decomposition ran.
        let dof_verdict = self.check_constraint_count();

        // Sort constraints by priority
        self.constraints.sort_by_key(|c| c.priority);

        // SKETCH-DCM #45 Slice 2: run the Newton core per connected
        // component of the constraint graph when there is more than
        // one. Components have block-diagonal Jacobians (zero coupling
        // by construction), so the per-component steps are the
        // whole-system steps restricted to each block — at
        // Σ O(pᵢ³) instead of O((Σpᵢ)³) per iteration.
        let outcome = self.run_newton_decomposed();

        // Determine final status with the precedence documented above.
        let status = if outcome.unstable {
            SolverStatus::Unstable
        } else if outcome.final_error >= self.tolerance {
            match dof_verdict {
                Some(over @ SolverStatus::OverConstrained { .. }) => over,
                _ => SolverStatus::NotConverged {
                    iterations: outcome.iterations,
                    final_error: outcome.final_error,
                },
            }
        } else if let Some(verdict) = dof_verdict {
            verdict
        } else {
            SolverStatus::Converged {
                iterations: outcome.iterations,
                final_error: outcome.final_error,
            }
        };

        SolverResult {
            status,
            entity_updates: self.get_entity_updates(),
            violations: self.get_violations(),
            solve_time_ms: start_time.elapsed().as_secs_f64() * 1000.0,
        }
    }

    /// The damped Newton-Raphson core, byte-for-byte the pre-Slice-2
    /// `solve` loop. Operates on whatever entity/constraint set this
    /// solver instance holds; callers are responsible for having
    /// sorted `constraints` by priority.
    fn run_newton(&mut self) -> NewtonOutcome {
        // Portions derived from SolidCraft (solidcraft-sketch/solver.rs,
        // `lm_compute`), Copyright (c) 2026 SolidCraft contributors,
        // MIT OR Apache-2.0 (see THIRD-PARTY-NOTICES.md). Modified for
        // Roshera: our priority row weights stay in the objective and the
        // acceptance test, damping is the plain identity on the involved
        // columns (motion weights wait for every column to be in mm),
        // and the run reports through `NewtonOutcome`.
        //
        // Levenberg-Marquardt: each iteration solves
        //     (JᵀW²J + λI) s = −JᵀW²e
        // and TRIES the full step. It is kept only if the weighted cost
        // Σ (w·e)² falls -- then λ shrinks (λ/3), trusting the
        // Gauss-Newton direction more -- otherwise the parameters are put
        // back and λ grows (4λ), shortening the step toward steepest
        // descent. A step that cannot be improved on by λ = 1e12 ends the
        // run where it is: never a step that made things worse. The
        // fixed-fraction step this replaces (x += 0.5·dx, kept whatever
        // it did) converged linearly and could climb.
        let weights = self.priority_weights();
        let mut errors = self.compute_constraint_errors();
        let mut error = l2(&errors);
        let mut cost = weighted_cost(&errors, &weights);
        // Set from the first normal matrix (see `LM_INITIAL_SCALE`).
        let mut lambda: Option<f64> = None;
        let mut iteration = 0;
        let mut unstable = false;

        while iteration < self.max_iterations {
            if !error.is_finite() {
                unstable = true;
                break;
            }
            if error < self.tolerance {
                break;
            }
            let jacobian = self.compute_jacobian();
            // Empty Jacobian (no free parameters or no constraint
            // equations) — nothing to update; exit cleanly.
            if jacobian.is_empty() || jacobian[0].is_empty() {
                break;
            }
            let Some(normal) = self.normal_equations(&jacobian, &errors, &weights) else {
                break;
            };
            let lambda = lambda.get_or_insert_with(|| {
                let nr = normal.a.len().max(1) as f64;
                let mean_diagonal = normal
                    .a
                    .iter()
                    .enumerate()
                    .map(|(k, row)| row[k])
                    .sum::<f64>()
                    / nr;
                (mean_diagonal * LM_INITIAL_SCALE).max(LM_MIN_LAMBDA)
            });
            let saved = self.ordered_free_params();
            let mut improved = false;
            for _attempt in 0..LM_MAX_ATTEMPTS {
                let mut a = normal.a.clone();
                for (k, row) in a.iter_mut().enumerate() {
                    row[k] += *lambda + LM_DIAGONAL_FLOOR;
                }
                match self.gaussian_elimination(a, normal.rhs.clone()) {
                    Ok(reduced) => {
                        let mut step = vec![0.0; jacobian[0].len()];
                        for (ri, &ci) in normal.involved.iter().enumerate() {
                            step[ci] = reduced[ri];
                        }
                        self.apply_updates(&step, 1.0);
                        let trial = self.compute_constraint_errors();
                        let trial_cost = weighted_cost(&trial, &weights);
                        if trial_cost.is_finite() && trial_cost < cost {
                            error = l2(&trial);
                            errors = trial;
                            cost = trial_cost;
                            *lambda = (*lambda / 3.0).max(LM_MIN_LAMBDA);
                            improved = true;
                            break;
                        }
                        self.restore_free_params(&saved);
                        *lambda *= 4.0;
                    }
                    // A system too close to singular for this λ: damp harder.
                    Err(()) => *lambda *= 10.0,
                }
                if *lambda > LM_MAX_LAMBDA {
                    break;
                }
            }
            if !improved {
                break;
            }
            iteration += 1;
        }

        NewtonOutcome {
            iterations: iteration,
            final_error: error,
            unstable,
        }
    }

    /// Put every free parameter back to the value a walk recorded.
    fn restore_free_params(&self, saved: &[FreeParameter]) {
        for param in saved {
            if let Some(mut state) = self.entity_state.get_mut(&param.entity) {
                if let Some(cell) = state.parameters.get_mut(param.index) {
                    *cell = param.value;
                }
            }
        }
    }

    /// Dispatch the Newton core over connected components (SKETCH-DCM
    /// #45 Slice 2 — decomposition phase 0).
    ///
    /// A sketch that is one component (or a solver with decomposition
    /// disabled) runs the whole-system core unchanged — the split can
    /// only ever SHRINK the system Newton sees (spec §3.1 step 5).
    ///
    /// With k > 1 components, each component gets a sub-solver holding
    /// clones of exactly its entities and constraints, runs the same
    /// Newton core, and its solved parameters are written back. The
    /// aggregate is externally indistinguishable from the whole path:
    ///
    /// - `final_error` is re-measured GLOBALLY over the full constraint
    ///   set at exit — the same quantity the whole-system loop exits
    ///   with (constraints without any live entity included).
    /// - `unstable` is true if ANY component's residual went non-finite
    ///   failed, matching the whole path's any-iteration-failure ⇒
    ///   `Unstable` precedence.
    /// - `iterations` is the max over components (the longest chain —
    ///   see `NewtonOutcome::iterations`).
    ///
    /// Numerical equivalence note: component Jacobians are exact
    /// diagonal blocks of the whole-system Jacobian (cross-component
    /// entries are structurally zero), so per-component Newton steps
    /// equal the whole-system steps restricted to each block whenever
    /// the plain normal-equation solve succeeds. The one legitimate
    /// divergence is the Tikhonov fallback on rank-deficient systems:
    /// λ scales with the LOCAL trace instead of the joint one, so
    /// under-constrained components take their own well-scaled
    /// minimum-norm step instead of one polluted by (or polluting)
    /// unrelated components. Residual/verdict equivalence is what the
    /// gate pins, per the campaign contract.
    fn run_newton_decomposed(&mut self) -> NewtonOutcome {
        if !self.decomposition_enabled {
            return self.run_dense_whole();
        }
        let components = self.split_components();
        if components.len() <= 1 {
            // Single component (SKETCH-DCM #45 Slice 3): offer the
            // whole system to the DR-planner in place. `run_plan`
            // snapshots the entity states and restores them on any
            // miss, so the dense fallback below starts from EXACTLY
            // the pre-slice state — behaviour on unplannable sketches
            // is byte-identical to the Slice-2 path.
            if self.dr_plan_enabled {
                match self.run_plan() {
                    PlanAttempt::Executed(stats) => {
                        self.merge_plan_stats(&stats);
                        let errors = self.compute_constraint_errors();
                        let final_error = errors.iter().map(|e| e * e).sum::<f64>().sqrt();
                        return NewtonOutcome {
                            iterations: stats.max_iterations,
                            final_error,
                            unstable: false,
                        };
                    }
                    PlanAttempt::Fallback => self.last_stats.plan_fallbacks += 1,
                    PlanAttempt::NoPlan => {}
                }
            }
            return self.run_dense_whole();
        }

        // The caller's tolerance bounds the GLOBAL residual norm.
        // k components that each stop at a local norm just under t
        // aggregate to a global norm up to √k·t, which would report
        // `NotConverged` for a solve the whole-system path calls
        // `Converged`. Tightening each component to t/√k makes the
        // aggregate provably meet the caller's tolerance:
        // ‖r‖ = √(Σ‖rᵢ‖²) < √(k·t²/k) = t.
        let active_components = components
            .iter()
            .filter(|component| !component.constraint_indices.is_empty())
            .count();
        let component_tolerance = if active_components > 1 {
            self.tolerance / (active_components as f64).sqrt()
        } else {
            self.tolerance
        };

        let mut iterations = 0usize;
        let mut unstable = false;
        for component in &components {
            // Entities with no constraint rows anywhere take no Newton
            // step in either path (their columns are structurally
            // uninvolved) — skip the sub-solve entirely.
            if component.constraint_indices.is_empty() {
                continue;
            }
            let mut sub = ConstraintSolver::new();
            sub.max_iterations = self.max_iterations;
            sub.tolerance = component_tolerance;
            sub.damping_factor = self.damping_factor;
            sub.decomposition_enabled = false;
            for entity in &component.entities {
                if let Some(state) = self.entity_state.get(entity) {
                    sub.entity_state.insert(*entity, state.value().clone());
                }
            }
            sub.constraints = component
                .constraint_indices
                .iter()
                .filter_map(|&i| self.constraints.get(i).cloned())
                .collect();

            // SKETCH-DCM #45 Slice 3: offer the component to the
            // DR-planner first. On `Fallback`/`NoPlan` the sub-solver's
            // state is pristine (`run_plan` restores its snapshot), so
            // the dense path below is byte-identical to Slice 2.
            let mut planned = false;
            if self.dr_plan_enabled {
                match sub.run_plan() {
                    PlanAttempt::Executed(stats) => {
                        self.merge_plan_stats(&stats);
                        iterations = iterations.max(stats.max_iterations);
                        planned = true;
                    }
                    PlanAttempt::Fallback => self.last_stats.plan_fallbacks += 1,
                    PlanAttempt::NoPlan => {}
                }
            }
            if !planned {
                let sub_params = sub.count_degrees_of_freedom();
                let outcome = sub.run_newton();
                self.record_run(outcome.iterations, sub_params);
                self.last_stats.dense_components += 1;
                iterations = iterations.max(outcome.iterations);
                unstable |= outcome.unstable;
            }

            for entity in &component.entities {
                if let Some(state) = sub.entity_state.get(entity) {
                    self.entity_state.insert(*entity, state.value().clone());
                }
            }
        }

        // Exit residual measured globally over the merged state —
        // exactly the quantity the whole-system loop exits with.
        let errors = self.compute_constraint_errors();
        let final_error = errors.iter().map(|e| e * e).sum::<f64>().sqrt();
        NewtonOutcome {
            iterations,
            final_error,
            unstable,
        }
    }

    /// Record one Newton run in [`Self::last_stats`]: a run
    /// participates only when it executed ≥ 1 iteration (see
    /// [`SolveStats`]).
    fn record_run(&mut self, iterations: usize, params: usize) {
        if iterations >= 1 {
            self.last_stats.newton_runs_iterated += 1;
            self.last_stats.iterated_params += params;
        }
    }

    /// Fold a planned component's execution stats into
    /// [`Self::last_stats`].
    fn merge_plan_stats(&mut self, stats: &PlanRunStats) {
        self.last_stats.newton_runs_iterated += stats.newton_runs_iterated;
        self.last_stats.iterated_params += stats.iterated_params;
        self.last_stats.planned_components += 1;
    }

    /// Whole-system dense Newton on `self` with stats accounting —
    /// the pre-Slice-3 path, byte-identical.
    fn run_dense_whole(&mut self) -> NewtonOutcome {
        let params = self.count_degrees_of_freedom();
        let outcome = self.run_newton();
        self.record_run(outcome.iterations, params);
        self.last_stats.dense_components += 1;
        outcome
    }

    // ── SKETCH-DCM #45 Slice 4: certificate probes ──────────────────

    /// Post-solve residual magnitude per constraint, in the solver's
    /// current constraint order. Each entry is `‖r_c‖₂` over the
    /// constraint's residual rows evaluated against the CURRENT entity
    /// state — call after [`Self::solve`] for solved-state readings.
    /// The certificate (SKETCH-DCM #45 Slice 4) surfaces these as
    /// per-constraint satisfied/violated facts and witness residuals;
    /// unlike the private violation list this does not threshold.
    pub fn residuals_by_constraint(&self) -> Vec<(ConstraintId, f64)> {
        self.constraints
            .iter()
            .map(|c| {
                let errors = self.evaluate_constraint_error(c);
                let mag = errors.iter().map(|e| e * e).sum::<f64>().sqrt();
                (c.id, mag)
            })
            .collect()
    }

    /// Per-component structural constrainment probe (SKETCH-DCM #45
    /// Slice 4). For every connected component of the constraint
    /// graph: its entities, its constraints (by id), whether the
    /// DR-planner can plan it completely (the certificate's
    /// planned-vs-dense stat), the number of rigid clusters the
    /// discovery produced, and the per-entity constrainment facts from
    /// [`super::dr_plan::analyze_constrainment`] — refined here so a
    /// parameter-less derived entity (a segment line) is `placed` only
    /// when every parent it derives from is placed. Deterministic:
    /// components ascend by smallest entity, facts by entity.
    pub(crate) fn component_probes(&self) -> Vec<ComponentProbe> {
        let components = self.split_components();
        let mut probes = Vec::with_capacity(components.len());
        for component in &components {
            let mut sub = ConstraintSolver::new();
            for entity in &component.entities {
                if let Some(state) = self.entity_state.get(entity) {
                    sub.entity_state.insert(*entity, state.value().clone());
                }
            }
            sub.constraints = component
                .constraint_indices
                .iter()
                .filter_map(|&i| self.constraints.get(i).cloned())
                .collect();
            let constraint_ids: Vec<ConstraintId> = sub.constraints.iter().map(|c| c.id).collect();

            let (complete_plan, cluster_count, mut facts) = match sub.extract_plan_inputs() {
                Some((entities, constraints)) => {
                    let complete =
                        super::dr_plan::plan_component(&entities, &constraints).is_some();
                    let analysis = super::dr_plan::analyze_constrainment(&entities, &constraints);
                    (complete, analysis.cluster_count, analysis.facts)
                }
                // Ghost refs (a constraint pointing at an entity with
                // no solver state): degrade conservatively — nothing
                // is claimed placed beyond parameter-less entities,
                // every free entity keeps its full freedom. The dense
                // solve path degrades the same constraints to zero
                // residuals, so no stronger claim would be honest.
                None => {
                    let mut facts: Vec<super::dr_plan::EntityConstrainmentFact> = component
                        .entities
                        .iter()
                        .filter_map(|entity| {
                            let state = self.entity_state.get(entity)?;
                            let free = state.value().free_param_count();
                            Some(super::dr_plan::EntityConstrainmentFact {
                                entity: *entity,
                                placed: free == 0,
                                free_dofs: free,
                                cluster: None,
                                overconsumed_dofs: 0,
                            })
                        })
                        .collect();
                    facts.sort_by_key(|f| f.entity);
                    (false, 0, facts)
                }
            };

            // Refine parameter-less DERIVED entities: a segment line
            // owns no parameters, but it is only "placed" when the
            // points it derives from are placed — otherwise it moves
            // with them (D-Cubed would paint it blue, not green).
            let placed_map: HashMap<EntityRef, bool> =
                facts.iter().map(|f| (f.entity, f.placed)).collect();
            for fact in facts.iter_mut() {
                if !fact.placed {
                    continue;
                }
                let Some(state) = self.entity_state.get(&fact.entity) else {
                    continue;
                };
                if state.value().free_param_count() > 0 {
                    continue;
                }
                let refs = state.value().derived_refs();
                drop(state);
                // A dangling ref (parent deleted) contributes no
                // freedom — treat it as placed, matching the entity's
                // legacy-degraded solver behaviour.
                let parents_placed = refs
                    .iter()
                    .all(|r| placed_map.get(r).copied().unwrap_or(true));
                if !parents_placed {
                    fact.placed = false;
                    // free_dofs stays 0: it owns no private parameters.
                }
            }

            probes.push(ComponentProbe {
                constraint_ids,
                complete_plan,
                cluster_count,
                facts,
            });
        }
        probes
    }

    // ── SKETCH-DCM #45 Slice 3: DR-plan execution ───────────────────
    //
    // Plan DISCOVERY lives in `dr_plan.rs` (pure, structural,
    // deterministic). Everything below is EXECUTION: running each
    // step as a small Newton solve against frozen placed geometry,
    // placing rigid clusters with an SE(2) transform solve, verifying
    // the achieved residuals, and restoring the pre-plan state on any
    // miss so the dense fallback reproduces pre-slice behaviour
    // exactly.

    /// Attempt DR-planned execution of this solver's system. The
    /// solver must already be scoped to ONE constraint-graph component
    /// (the whole system when it is a single component, or a Slice-2
    /// component sub-solver) with `constraints` priority-sorted.
    ///
    /// - [`PlanAttempt::NoPlan`]: no complete plan exists (entity
    ///   states untouched) — caller runs the dense core.
    /// - [`PlanAttempt::Fallback`]: a plan executed but failed
    ///   verification or hit a numerical anomaly; entity states have
    ///   been RESTORED to the pre-plan snapshot — caller runs the
    ///   dense core from exactly the state it would have seen before
    ///   this slice existed.
    /// - [`PlanAttempt::Executed`]: verified success; entity states
    ///   hold the solution.
    ///
    /// # Verification (the honesty gate)
    ///
    /// Plan discovery is generic-rigidity counting and can be lied to
    /// by degenerate geometry (spec §3.1: counting ⇒ *generically*
    /// rigid). Every planned solve is therefore verified: the
    /// unweighted L2 norm over all HARD (Required/High) enforced
    /// residuals must come in under the solver tolerance, widened by
    /// a soft-pull allowance when best-effort (Medium/Low) rows are
    /// present: at the weighted-least-squares stationary point a soft
    /// row legitimately displaces hard residuals by up to
    /// ~w²·|r_soft| (gradient norms are O(1) — coordinate rows are
    /// exactly unit), so demanding plain tolerance would spuriously
    /// fail every drag. The 10× factor is margin for non-unit
    /// gradient ratios; a configuration beyond it falls back to dense
    /// — slower, never wrong.
    fn run_plan(&mut self) -> PlanAttempt {
        // Already-satisfied components skip planning entirely: the
        // dense core exits at iteration 0 after ONE residual
        // evaluation — exactly what this check costs — so planning
        // here would only add discovery + per-step overhead to every
        // untouched component of an interactive drag frame (the
        // Slice-2 4–5 ms drag frame tripled before this early-out).
        let errors = self.compute_constraint_errors();
        let norm = errors.iter().map(|e| e * e).sum::<f64>().sqrt();
        if norm < self.tolerance {
            return PlanAttempt::NoPlan;
        }

        let Some((entities, constraints)) = self.extract_plan_inputs() else {
            return PlanAttempt::NoPlan;
        };
        let Some(plan) = super::dr_plan::plan_component(&entities, &constraints) else {
            return PlanAttempt::NoPlan;
        };
        if plan.steps.is_empty() {
            return PlanAttempt::NoPlan;
        }

        let snapshot: Vec<(EntityRef, EntityState)> = self
            .entity_state
            .iter()
            .map(|entry| (*entry.key(), entry.value().clone()))
            .collect();

        // Each step stopping just under the component tolerance would
        // aggregate to √s·t over s steps; tighten per step so the
        // component-level norm provably meets `self.tolerance` — the
        // same argument as the Slice-2 per-component √k tightening.
        let step_tolerance = self.tolerance / (plan.steps.len() as f64).sqrt();

        let mut stats = PlanRunStats::default();
        let mut anomaly = false;
        for step in &plan.steps {
            let run = match step {
                super::dr_plan::PlanStep::Extend {
                    entity,
                    constraints: hard,
                    soft,
                } => self.execute_extend(*entity, hard, soft, step_tolerance),
                super::dr_plan::PlanStep::PlaceCluster {
                    entities: cluster,
                    internal,
                    boundary,
                    soft,
                } => self.execute_place_cluster(cluster, internal, boundary, soft, step_tolerance),
            };
            match run {
                Ok(step_run) => {
                    if step_run.iterations >= 1 {
                        stats.newton_runs_iterated += 1;
                        stats.iterated_params += step_run.params;
                    }
                    stats.max_iterations = stats.max_iterations.max(step_run.iterations);
                }
                Err(()) => {
                    anomaly = true;
                    break;
                }
            }
        }

        if !anomaly {
            let hard_norm = self.hard_enforced_residual_norm();
            let threshold = self.tolerance + 10.0 * self.soft_pull_allowance();
            if hard_norm < threshold {
                return PlanAttempt::Executed(stats);
            }
        }

        for (entity, state) in snapshot {
            self.entity_state.insert(entity, state);
        }
        PlanAttempt::Fallback
    }

    /// Build the abstract component model the planner consumes:
    /// entities with their free parameter counts, constraints with
    /// their variable sets expanded through the shared-variable model.
    /// Returns `None` when any constraint references an entity with no
    /// solver state (ghost refs) — the dense path's degrade-to-zero
    /// residual semantics must be preserved verbatim there.
    fn extract_plan_inputs(
        &self,
    ) -> Option<(
        Vec<super::dr_plan::PlanEntity>,
        Vec<super::dr_plan::PlanConstraint>,
    )> {
        use std::collections::BTreeSet;

        let mut entities = Vec::new();
        let mut free_map: HashMap<EntityRef, usize> = HashMap::new();
        let mut derived_map: HashMap<EntityRef, Vec<EntityRef>> = HashMap::new();
        for entry in self.entity_state.iter() {
            let entity = *entry.key();
            let state = entry.value();
            let free = state.free_param_count();
            free_map.insert(entity, free);
            derived_map.insert(entity, state.derived_refs());
            entities.push(super::dr_plan::PlanEntity {
                entity,
                free_dofs: free,
                // SE(2) cluster transforms are exact only for plain
                // 2-DOF points (their parameters ARE plane
                // coordinates). Everything else still takes Extend
                // steps, which need no transform.
                cluster_capable: matches!(entity, EntityRef::Point(_)) && free == 2,
            });
        }
        // Insertion order, not `EntityRef` order (Task 48): the
        // planner processes the entity list as given, so an
        // `EntityRef` sort would hand the DR-planner a fresh order --
        // and therefore a fresh step sequence and a fresh Newton
        // iterate -- in every process. `sequence_of` reads the state
        // the entity was just collected from, so the lookup cannot
        // miss; the `UNSEQUENCED_ENTITY_STATE` tie-break falls back to
        // the entity for states no `add_entity` ever stamped.
        let sequence_of = |entity: &EntityRef| {
            self.entity_state
                .get(entity)
                .map(|s| s.sequence)
                .unwrap_or(UNSEQUENCED_ENTITY_STATE)
        };
        entities.sort_by(|a, b| {
            sequence_of(&a.entity)
                .cmp(&sequence_of(&b.entity))
                .then_with(|| a.entity.cmp(&b.entity))
        });

        let mut constraints = Vec::with_capacity(self.constraints.len());
        for (index, c) in self.constraints.iter().enumerate() {
            let mut vars: BTreeSet<EntityRef> = BTreeSet::new();
            for raw in &c.entities {
                let free = *free_map.get(raw)?;
                if free > 0 {
                    vars.insert(*raw);
                }
                for derived in derived_map.get(raw).map(Vec::as_slice).unwrap_or(&[]) {
                    let dfree = *free_map.get(derived)?;
                    if dfree > 0 {
                        vars.insert(*derived);
                    }
                }
            }
            constraints.push(super::dr_plan::PlanConstraint {
                index,
                dof_removed: c.degrees_of_freedom_removed(),
                hard: super::dr_plan::is_hard_priority(c.priority),
                // Shape-AWARE. `is_numerically_enforced` is a
                // TYPE-level fact ("this kind has a residual at all");
                // a constraint whose SHAPE the kernel does not define
                // has no residual either, and `dr_plan::plan_component`
                // must refuse to plan a component containing one for
                // exactly the same reason it refuses an unenforced
                // kind: no step could ever satisfy it, so a plan that
                // claimed to place the component would be a lie.
                // Without the second half a `Parallel(circle, circle)`
                // was planned as though it pinned an angle.
                enforced: c.constraint_type.is_numerically_enforced() && c.shape_is_defined(),
                grounded: super::dr_plan::references_frame(&c.constraint_type),
                vars: vars.into_iter().collect(),
            });
        }
        Some((entities, constraints))
    }

    /// Register everything a step's constraints can read into a step
    /// solver: `free_entities` keep their live state (and fixed
    /// masks); every other referenced entity — including derived-ref
    /// targets, which residual accessors reach through — is cloned
    /// FROZEN so the step cannot move placed geometry.
    fn register_step_entities(
        &self,
        step_solver: &ConstraintSolver,
        step_constraints: &[Constraint],
        free_entities: &[EntityRef],
    ) -> Result<(), ()> {
        let free_set: HashSet<EntityRef> = free_entities.iter().copied().collect();
        let mut queue: Vec<EntityRef> = free_entities.to_vec();
        for c in step_constraints {
            queue.extend(c.entities.iter().copied());
        }
        let mut seen: HashSet<EntityRef> = HashSet::new();
        while let Some(entity) = queue.pop() {
            if !seen.insert(entity) {
                continue;
            }
            let Some(state) = self.entity_state.get(&entity) else {
                return Err(());
            };
            queue.extend(state.value().derived_refs());
            let cloned = if free_set.contains(&entity) {
                state.value().clone()
            } else {
                state.value().frozen()
            };
            drop(state);
            step_solver.entity_state.insert(entity, cloned);
        }
        Ok(())
    }

    /// Build a step solver with this solver's tunables (decomposition
    /// and planning off — a step IS a leaf).
    fn step_solver(&self, step_tolerance: f64) -> ConstraintSolver {
        let mut mini = ConstraintSolver::new();
        mini.max_iterations = self.max_iterations;
        mini.tolerance = step_tolerance;
        mini.damping_factor = self.damping_factor;
        mini.decomposition_enabled = false;
        mini.dr_plan_enabled = false;
        mini
    }

    /// Clone the constraints at `indices`, priority-sorted (the
    /// `run_newton` contract).
    fn step_constraints(&self, indices: &[usize]) -> Result<Vec<Constraint>, ()> {
        let mut out = Vec::with_capacity(indices.len());
        for &i in indices {
            out.push(self.constraints.get(i).ok_or(())?.clone());
        }
        out.sort_by_key(|c| c.priority);
        Ok(out)
    }

    /// Execute an `Extend` step: solve `target`'s free parameters
    /// against its consumed constraints (plus soft passengers) with
    /// all placed geometry frozen, then adopt the solved state.
    fn execute_extend(
        &mut self,
        target: EntityRef,
        hard_indices: &[usize],
        soft_indices: &[usize],
        step_tolerance: f64,
    ) -> Result<StepRun, ()> {
        let mut mini = self.step_solver(step_tolerance);
        let all_indices: Vec<usize> = hard_indices
            .iter()
            .chain(soft_indices.iter())
            .copied()
            .collect();
        let constraints = self.step_constraints(&all_indices)?;
        self.register_step_entities(&mini, &constraints, &[target])?;
        mini.constraints = constraints;

        let params = mini.count_degrees_of_freedom();
        let outcome = mini.run_newton();
        if outcome.unstable {
            return Err(());
        }
        let solved = mini.entity_state.get(&target).ok_or(())?.value().clone();
        self.entity_state.insert(target, solved);
        Ok(StepRun {
            iterations: outcome.iterations,
            params,
        })
    }

    /// Execute a `PlaceCluster` step.
    ///
    /// Phase 1 — internal shape solve: the cluster's own Newton run
    /// over its internal (shape) constraints. The system is
    /// rank-deficient by exactly the 3 rigid-body DOF, so the
    /// Tikhonov fallback in `solve_linear_system` yields the
    /// minimum-norm shape solution nearest the current state.
    ///
    /// Phase 2 — SE(2) placement: solve the 3 placement unknowns
    /// `(tx, ty, θ)` (rotation about the cluster centroid for
    /// conditioning) against the boundary constraints with a damped
    /// Newton on a finite-difference 3-column Jacobian, reusing
    /// `solve_linear_system` for the weighted normal equations. The
    /// rigid transform preserves the internally-solved shape exactly,
    /// which is the whole point of the decomposition: internal
    /// residuals cannot regress during placement.
    fn execute_place_cluster(
        &mut self,
        cluster: &[EntityRef],
        internal_indices: &[usize],
        boundary_indices: &[usize],
        soft_indices: &[usize],
        step_tolerance: f64,
    ) -> Result<StepRun, ()> {
        // Phase 1: internal shape.
        let mut internal_iterations = 0usize;
        let mut params = 0usize;
        if !internal_indices.is_empty() {
            let mut mini = self.step_solver(step_tolerance);
            let constraints = self.step_constraints(internal_indices)?;
            self.register_step_entities(&mini, &constraints, cluster)?;
            mini.constraints = constraints;
            params = mini.count_degrees_of_freedom();
            let outcome = mini.run_newton();
            if outcome.unstable {
                return Err(());
            }
            internal_iterations = outcome.iterations;
            for entity in cluster {
                let solved = mini.entity_state.get(entity).ok_or(())?.value().clone();
                self.entity_state.insert(*entity, solved);
            }
        }

        // Phase 2: rigid placement.
        let scratch = self.step_solver(step_tolerance);
        let all_indices: Vec<usize> = boundary_indices
            .iter()
            .chain(soft_indices.iter())
            .copied()
            .collect();
        let constraints = self.step_constraints(&all_indices)?;
        self.register_step_entities(&scratch, &constraints, cluster)?;
        let mut scratch = scratch;
        scratch.constraints = constraints;

        // Base positions after the internal solve. Cluster members
        // are guaranteed plain 2-DOF points by the planner's
        // `cluster_capable` gate.
        let mut base: Vec<(EntityRef, f64, f64)> = Vec::with_capacity(cluster.len());
        for entity in cluster {
            let state = self.entity_state.get(entity).ok_or(())?;
            if state.value().parameters.len() < 2 {
                return Err(());
            }
            base.push((
                *entity,
                state.value().parameters[0],
                state.value().parameters[1],
            ));
        }
        if base.is_empty() {
            return Err(());
        }
        let cx = base.iter().map(|(_, x, _)| x).sum::<f64>() / base.len() as f64;
        let cy = base.iter().map(|(_, _, y)| y).sum::<f64>() / base.len() as f64;

        let apply = |scratch: &ConstraintSolver, u: &[f64; 3]| {
            let (sin_t, cos_t) = u[2].sin_cos();
            for (entity, bx, by) in &base {
                let dx = bx - cx;
                let dy = by - cy;
                if let Some(mut state) = scratch.entity_state.get_mut(entity) {
                    state.parameters[0] = cx + cos_t * dx - sin_t * dy + u[0];
                    state.parameters[1] = cy + sin_t * dx + cos_t * dy + u[1];
                }
            }
        };

        let mut u = [0.0f64; 3];
        let mut placement_iterations = 0usize;
        let h = 1e-8;
        while placement_iterations < self.max_iterations {
            apply(&scratch, &u);
            let errors = scratch.compute_constraint_errors();
            let norm = errors.iter().map(|e| e * e).sum::<f64>().sqrt();
            if norm < step_tolerance {
                break;
            }
            let mut jacobian = vec![vec![0.0; 3]; errors.len()];
            for k in 0..3 {
                let mut plus = u;
                plus[k] += h;
                apply(&scratch, &plus);
                let errors_plus = scratch.compute_constraint_errors();
                let mut minus = u;
                minus[k] -= h;
                apply(&scratch, &minus);
                let errors_minus = scratch.compute_constraint_errors();
                for (j, (ep, em)) in errors_plus.iter().zip(errors_minus.iter()).enumerate() {
                    jacobian[j][k] = (ep - em) / (2.0 * h);
                }
            }
            let delta = scratch.solve_linear_system(&jacobian, &errors)?;
            if delta.len() < 3 {
                return Err(());
            }
            u[0] += self.damping_factor * delta[0];
            u[1] += self.damping_factor * delta[1];
            u[2] += self.damping_factor * delta[2];
            placement_iterations += 1;
        }
        apply(&scratch, &u);

        // Adopt the placed positions, preserving each entity's own
        // fixed mask and derived metadata from the live state.
        for (entity, _, _) in &base {
            let placed = scratch.entity_state.get(entity).ok_or(())?;
            let (px, py) = (placed.value().parameters[0], placed.value().parameters[1]);
            drop(placed);
            let Some(mut live) = self.entity_state.get_mut(entity) else {
                return Err(());
            };
            if live.parameters.len() < 2 {
                return Err(());
            }
            live.parameters[0] = px;
            live.parameters[1] = py;
        }

        Ok(StepRun {
            iterations: internal_iterations.max(placement_iterations),
            params: params.max(3),
        })
    }

    /// Unweighted L2 norm over the residuals of every HARD
    /// (Required/High) numerically-enforced constraint — the plan
    /// verification quantity.
    fn hard_enforced_residual_norm(&self) -> f64 {
        self.constraints
            .iter()
            .filter(|c| {
                super::dr_plan::is_hard_priority(c.priority)
                    && c.constraint_type.is_numerically_enforced()
            })
            .flat_map(|c| self.evaluate_constraint_error(c))
            .map(|e| e * e)
            .sum::<f64>()
            .sqrt()
    }

    /// Legitimate hard-residual displacement allowance from soft
    /// (Medium/Low) rows: Σ w²·‖r_soft‖ over enforced soft
    /// constraints, evaluated at the current state. See `run_plan`.
    fn soft_pull_allowance(&self) -> f64 {
        self.constraints
            .iter()
            .filter(|c| {
                !super::dr_plan::is_hard_priority(c.priority)
                    && c.constraint_type.is_numerically_enforced()
            })
            .map(|c| {
                let w = priority_weight(c.priority);
                let errors = self.evaluate_constraint_error(c);
                w * w * errors.iter().map(|e| e * e).sum::<f64>().sqrt()
            })
            .sum()
    }

    /// Every entity that shares a connected component with one of the
    /// given constraints.
    ///
    /// Components share no variable, so a component whose constraints
    /// all hold is a solution of its own however the others fare. The
    /// sketch bridge uses this to keep the geometry of exactly the
    /// components a solve could not settle, and write the rest.
    pub(crate) fn entities_sharing_a_component_with(
        &self,
        constraints: &HashSet<ConstraintId>,
    ) -> HashSet<EntityRef> {
        let mut entities = HashSet::new();
        if constraints.is_empty() {
            return entities;
        }
        for component in self.split_components() {
            let touched = component.constraint_indices.iter().any(|&i| {
                self.constraints
                    .get(i)
                    .is_some_and(|c| constraints.contains(&c.id))
            });
            if touched {
                entities.extend(component.entities.iter().copied());
            }
        }
        entities
    }

    /// Build the connected components of the current constraint graph.
    ///
    /// Nodes are the registered entities; edges are (a) every
    /// constraint's entity set and (b) the Slice-1 shared-variable
    /// references — a derived segment/arc is structurally coupled to
    /// its endpoint points, a shared-center circle/arc to its center
    /// point, so they must solve together even without an explicit
    /// constraint between them.
    fn split_components(&self) -> Vec<super::decompose::ConstraintComponent> {
        let mut nodes: Vec<EntityRef> = Vec::new();
        let mut shared_ref_edges: Vec<(EntityRef, EntityRef)> = Vec::new();
        for entry in self.entity_state.iter() {
            let owner = *entry.key();
            nodes.push(owner);
            // Route through `derived_refs` so EVERY derived-entity
            // kind couples structurally — segments/arcs/centers
            // (Slice 1) AND shared-CP splines (Slice 7). Building the
            // edges from the individual fields here previously left a
            // shared-CP spline's control points in foreign components,
            // so the component sub-solver could not reconstruct the
            // curve and every continuity residual refused.
            for derived in entry.value().derived_refs() {
                shared_ref_edges.push((owner, derived));
            }
        }
        let constraint_entities: Vec<&[EntityRef]> = self
            .constraints
            .iter()
            .map(|c| c.entities.as_slice())
            .collect();
        super::decompose::connected_components(&nodes, &shared_ref_edges, &constraint_entities)
    }

    /// Check if system is properly constrained — folded PER COMPONENT
    /// (SKETCH-DCM #45 slice H4).
    ///
    /// Pre-H4 this compared the two GLOBAL tallies
    /// (`count_degrees_of_freedom` / `count_constraint_dof`) directly.
    /// That comparison can cancel: a component +1 over-constrained and
    /// a disjoint component -1 under-constrained sum to a balanced
    /// global count, so this returned `None` — which lets `solve()`
    /// fall through to Newton's `Converged`/`NotConverged` outcome
    /// even though a component is genuinely, structurally broken. The
    /// fold instead asks each connected component of the constraint
    /// graph (`split_components`) for its own uncancelled verdict:
    /// any component over-constrained wins (excess summed over just
    /// the over components — a conflict is a soundness problem); else
    /// any component under-constrained (deficit summed over just the
    /// under components — slack is an incompleteness problem); else
    /// `None`, unchanged from before, so a perfectly balanced system
    /// still lets Newton's own outcome show through.
    ///
    /// Called BEFORE `solve()` sorts `self.constraints` by priority
    /// (see `solve`'s call site) and does not mutate `self` — this is
    /// a second, independent `split_components()` call, not a reuse of
    /// one computed elsewhere, so it is unaffected by that ordering
    /// either way. The split itself is O(entities + constraints)
    /// union-find, negligible next to the Newton iterations it gates.
    fn check_constraint_count(&self) -> Option<SolverStatus> {
        use std::cmp::Ordering;

        let components = self.split_components();
        let mut any_over = false;
        let mut any_under = false;
        let mut over_excess: usize = 0;
        let mut under_deficit: usize = 0;
        for component in &components {
            let total_dof: usize = component
                .entities
                .iter()
                .filter_map(|e| self.entity_state.get(e))
                .map(|state| state.free_param_count())
                .sum();
            let constraints_dof: usize = component
                .constraint_indices
                .iter()
                .filter_map(|&i| self.constraints.get(i))
                .map(|c| c.degrees_of_freedom_removed())
                .sum();
            match constraints_dof.cmp(&total_dof) {
                Ordering::Greater => {
                    any_over = true;
                    over_excess += constraints_dof - total_dof;
                }
                Ordering::Less => {
                    any_under = true;
                    under_deficit += total_dof - constraints_dof;
                }
                Ordering::Equal => {}
            }
        }

        if any_over {
            Some(SolverStatus::OverConstrained {
                conflicting_constraints: over_excess,
            })
        } else if any_under {
            Some(SolverStatus::UnderConstrained {
                degrees_of_freedom: under_deficit,
            })
        } else {
            None
        }
    }

    /// Count total degrees of freedom
    fn count_degrees_of_freedom(&self) -> usize {
        self.entity_state
            .iter()
            .map(|entry| entry.value().free_param_count())
            .sum()
    }

    /// Count degrees of freedom removed by constraints
    fn count_constraint_dof(&self) -> usize {
        self.constraints
            .iter()
            .map(|c| c.degrees_of_freedom_removed())
            .sum()
    }

    /// Compute constraint errors (unweighted).
    ///
    /// The Newton-Raphson convergence check operates on these raw
    /// residuals — applying priority weights here would let the
    /// loop exit while the true geometric residual is still above
    /// tolerance, just because a low-priority constraint scaled the
    /// residual norm down. Priority weighting is applied inside
    /// [`solve_linear_system`] where it belongs (weighted least
    /// squares is a property of the linear solve, not of the
    /// residual measurement).
    fn compute_constraint_errors(&self) -> Vec<f64> {
        self.constraints
            .iter()
            .flat_map(|constraint| self.evaluate_constraint_error(constraint))
            .collect()
    }

    /// Per-residual priority weight vector, in the same row order as
    /// [`compute_constraint_errors`] / [`compute_jacobian`]. Each
    /// constraint contributes `constraint_error_count(c)` consecutive
    /// entries, all set to `priority_weight(c.priority)`. Used by
    /// [`solve_linear_system`] to assemble a weighted normal-equation
    /// matrix.
    fn priority_weights(&self) -> Vec<f64> {
        let mut weights = Vec::new();
        for c in &self.constraints {
            let w = priority_weight(c.priority);
            for _ in 0..self.constraint_error_count(c) {
                weights.push(w);
            }
        }
        weights
    }

    /// Evaluate error for a single constraint
    fn evaluate_constraint_error(&self, constraint: &Constraint) -> Vec<f64> {
        // THE SHAPE GATE. A constraint whose arity or entity kinds the
        // kernel does not define gets the irreducible refusal residual
        // in EVERY row it budgets — never a zero row, which reads
        // exactly like "satisfied" to `get_violations`, to the
        // convergence test, and to the certificate.
        //
        // One gate, driven from the ONE definition of shape
        // (`Constraint::shape_is_defined`), rather than a refusal
        // hand-written into each of ~12 classic arms: the row count
        // comes from `constraint_error_count`, so the row-budget
        // contract `compute_jacobian` depends on holds by
        // construction. `degrees_of_freedom_removed` reads the same
        // predicate and debits zero, so the refusal and the DOF tally
        // cannot drift apart.
        if !constraint.shape_is_defined() {
            return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; self.constraint_error_count(constraint)];
        }
        match &constraint.constraint_type {
            ConstraintType::Geometric(gc) => {
                self.evaluate_geometric_constraint(gc, &constraint.entities)
            }
            ConstraintType::Dimensional(dc) => {
                self.evaluate_dimensional_constraint(dc, &constraint.entities)
            }
        }
    }

    /// Evaluate geometric constraint error
    fn evaluate_geometric_constraint(
        &self,
        gc: &GeometricConstraint,
        entities: &[EntityRef],
    ) -> Vec<f64> {
        match gc {
            GeometricConstraint::Coincident => {
                // Two points should have same position
                if entities.len() == 2 {
                    if let (Some(p1), Some(p2)) = (
                        self.get_point_position(&entities[0]),
                        self.get_point_position(&entities[1]),
                    ) {
                        vec![p1.x - p2.x, p1.y - p2.y]
                    } else {
                        vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                    }
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            GeometricConstraint::Parallel => {
                // Two lines should have same direction
                if entities.len() == 2 {
                    if let (Some(d1), Some(d2)) = (
                        self.get_line_direction(&entities[0]),
                        self.get_line_direction(&entities[1]),
                    ) {
                        // Cross product should be zero
                        vec![d1.cross(&d2)]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Perpendicular => {
                // Two lines should be at 90 degrees
                if entities.len() == 2 {
                    if let (Some(d1), Some(d2)) = (
                        self.get_line_direction(&entities[0]),
                        self.get_line_direction(&entities[1]),
                    ) {
                        // Dot product should be zero
                        vec![d1.dot(&d2)]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Horizontal => {
                // Line should be horizontal (direction.y = 0)
                if entities.len() == 1 {
                    if let Some(dir) = self.get_line_direction(&entities[0]) {
                        vec![dir.y]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Vertical => {
                // Line should be vertical (direction.x = 0)
                if entities.len() == 1 {
                    if let Some(dir) = self.get_line_direction(&entities[0]) {
                        vec![dir.x]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Tangent => match entities {
                // Two round curves touching.
                [a, b] if a.is_round() && b.is_round() => self.evaluate_round_tangent(a, b),
                // A line tangent to a circle or arc.
                [a, b] => self.evaluate_tangent_constraint(a, b),
                _ => Self::unsupported_residual(),
            },
            GeometricConstraint::Concentric => {
                // Two circles/arcs share same center
                if entities.len() == 2 {
                    if let (Some(c1), Some(c2)) = (
                        self.get_circle_center(&entities[0]),
                        self.get_circle_center(&entities[1]),
                    ) {
                        vec![c1.x - c2.x, c1.y - c2.y]
                    } else {
                        vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                    }
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            GeometricConstraint::Equal => {
                // Two entities have equal dimension
                if entities.len() == 2 {
                    self.evaluate_equal_constraint(&entities[0], &entities[1])
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Symmetric => {
                // Entities symmetric about a line
                if entities.len() == 3 {
                    self.evaluate_symmetric_constraint(&entities[0], &entities[1], &entities[2])
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            GeometricConstraint::PointOnCurve => {
                // Point lies on curve
                if entities.len() == 2 {
                    self.evaluate_point_on_curve(&entities[0], &entities[1])
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Midpoint => {
                // Point at midpoint of line
                if entities.len() == 2 {
                    self.evaluate_midpoint_constraint(&entities[0], &entities[1])
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            GeometricConstraint::Collinear => {
                // Three points are collinear
                if entities.len() == 3 {
                    self.evaluate_collinear_constraint(&entities[0], &entities[1], &entities[2])
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::SmoothTangent => {
                // G1 continuity between curves (SKETCH-DCM #45
                // Slice 7): one tangency row at the join; the
                // 2-entity and 3-entity ([c1, c2, connection_point])
                // arities are both real, and unsupported pairings
                // REFUSE — never a silent zero.
                self.evaluate_g1_continuity(entities)
            }
            GeometricConstraint::CurvatureContinuity => {
                // G2 continuity (SKETCH-DCM #45 Slice 7): tangency
                // row + TRAVERSAL-SIGNED curvature row at the join.
                // The row budget is 2 in `constraint_error_count`;
                // refusals emit 2 refuse rows to keep it exact.
                self.evaluate_g2_continuity(entities)
            }
            GeometricConstraint::IntersectionAngle(target_angle) => {
                // Entities are [line1, line2, intersection_point]; the
                // constrained quantity is the angle between the two line
                // directions (the point only locates where they meet, so it
                // does not enter the residual). See `angle_residual` for why
                // this is a single-valued vector residual rather than a
                // scalar cross/dot.
                if entities.len() >= 2 {
                    self.angle_residual(&entities[0], &entities[1], *target_angle)
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            GeometricConstraint::EqualArea => {
                // Two closed entities enclose the same area: A₁ − A₂ = 0.
                if entities.len() == 2 {
                    match (
                        self.entity_area(&entities[0]),
                        self.entity_area(&entities[1]),
                    ) {
                        (Some(a1), Some(a2)) => vec![a1 - a2],
                        // An entity kind with no defined area here — refuse
                        // rather than fake a satisfied (zero) residual.
                        _ => Self::unsupported_residual(),
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::EqualPerimeter => {
                // Two closed entities have the same boundary length.
                if entities.len() == 2 {
                    match (
                        self.entity_perimeter(&entities[0]),
                        self.entity_perimeter(&entities[1]),
                    ) {
                        (Some(p1), Some(p2)) => vec![p1 - p2],
                        _ => Self::unsupported_residual(),
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            GeometricConstraint::Centroid => {
                // entities = [point, closed_curve]; the point sits at the
                // curve's centre of mass. Two residuals (Δx, Δy) — matches
                // `constraint_error_count` and the 2 DOF it removes.
                if entities.len() == 2 {
                    if let (Some(p), Some(c)) = (
                        self.get_point_position(&entities[0]),
                        self.entity_centroid(&entities[1]),
                    ) {
                        vec![p.x - c.x, p.y - c.y]
                    } else {
                        // Keep the row budget (2) stable on failure.
                        vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                    }
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            // Offset-pair correspondence (SKETCH-DCM #45 Slice 6).
            GeometricConstraint::Offset => self.evaluate_offset_constraint(entities),
            // One line tangent to N curves (SKETCH-DCM #45 Slice 6).
            GeometricConstraint::MultiTangent => self.evaluate_multitangent_constraint(entities),
            // Stationary curvature at a point's foot (SKETCH-DCM #45
            // Slice 7): ∂κ/∂u = 0 on `[spline, point]`; every other
            // shape refuses per-shape (the Offset/MultiTangent
            // precedent).
            GeometricConstraint::CurvatureExtremum => self.evaluate_curvature_extremum(entities),
            // Recognised but not yet enforceable with a real equation.
            // Emit an irreducible residual so the solver refuses to claim
            // a solve rather than silently DOF-counting it (it also
            // removes 0 DOF — see `degrees_of_freedom_removed`).
            GeometricConstraint::ContactConstraint => Self::unsupported_residual(),
        }
    }

    /// Evaluate dimensional constraint error
    fn evaluate_dimensional_constraint(
        &self,
        dc: &DimensionalConstraint,
        entities: &[EntityRef],
    ) -> Vec<f64> {
        match dc {
            DimensionalConstraint::Distance(target_dist) => {
                // From a point to a line: perpendicular to the line's
                // carrier, as a drawing dimensions it.
                if let [a, b] = entities {
                    let point_line = match (a, b) {
                        (EntityRef::Point(_), EntityRef::Line(_)) => Some((a, b)),
                        (EntityRef::Line(_), EntityRef::Point(_)) => Some((b, a)),
                        _ => None,
                    };
                    if let Some((point, line)) = point_line {
                        return match self.point_to_line_distance(point, line) {
                            Some(d) => vec![d - target_dist],
                            None => Self::unsupported_residual(),
                        };
                    }
                }
                // Distance between two points
                if entities.len() == 2 {
                    if let (Some(p1), Some(p2)) = (
                        self.get_point_position(&entities[0]),
                        self.get_point_position(&entities[1]),
                    ) {
                        let current_dist = p1.distance_to(&p2);
                        vec![current_dist - target_dist]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::Radius(target_radius) => {
                // Radius of circle or arc
                if entities.len() == 1 {
                    if let Some(radius) = self.get_circle_radius(&entities[0]) {
                        vec![radius - target_radius]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::XCoordinate(target_x) => {
                // X coordinate of point
                if entities.len() == 1 {
                    if let Some(pos) = self.get_point_position(&entities[0]) {
                        vec![pos.x - target_x]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::YCoordinate(target_y) => {
                // Y coordinate of point
                if entities.len() == 1 {
                    if let Some(pos) = self.get_point_position(&entities[0]) {
                        vec![pos.y - target_y]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::Angle(target_angle) => {
                // Fixed angle (radians) between two line directions.
                if entities.len() >= 2 {
                    self.angle_residual(&entities[0], &entities[1], *target_angle)
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            DimensionalConstraint::Length(target_len) => {
                // Length of a line segment: |segment| − target.
                if entities.len() == 1 {
                    if let Some(len) = self.get_line_length(&entities[0]) {
                        vec![len - target_len]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::Diameter(target_dia) => {
                // Diameter of a circle/arc: 2·radius − target.
                if entities.len() == 1 {
                    if let Some(radius) = self.get_circle_radius(&entities[0]) {
                        vec![2.0 * radius - target_dia]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::Area(target_area) => {
                // Enclosed area of a closed entity: A − target.
                if entities.len() == 1 {
                    match self.entity_area(&entities[0]) {
                        Some(area) => vec![area - target_area],
                        None => Self::unsupported_residual(),
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::Perimeter(target_perim) => {
                // Boundary length of a closed entity: P − target.
                if entities.len() == 1 {
                    match self.entity_perimeter(&entities[0]) {
                        Some(perim) => vec![perim - target_perim],
                        None => Self::unsupported_residual(),
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::ArcLength(target_len) => {
                // Two arities:
                //  - `[curve]` — swept length of an arc/circle:
                //    L − target.
                //  - `[arc, p, q]` (SKETCH-DCM #45 follow-ups A) —
                //    arc length BETWEEN two points' angular feet along
                //    the rail's stored traversal:
                //    r · sweep(foot(p) → foot(q)) − target. Carrier-
                //    based (feet are pure angles about the live
                //    center), so the spacing stays arc-length-TRUE
                //    under rail deformation — the curve_pattern
                //    maintenance for arc rails.
                // Unsupported shapes refuse irreducibly.
                match entities {
                    [e] => match self.entity_arc_length(e) {
                        Some(len) => vec![len - target_len],
                        None => Self::unsupported_residual(),
                    },
                    [rail @ EntityRef::Arc(_), p @ EntityRef::Point(_), q @ EntityRef::Point(_)] => {
                        let (Some(center), Some(radius), Some(pp), Some(pq)) = (
                            self.get_circle_center(rail),
                            self.get_circle_radius(rail),
                            self.get_point_position(p),
                            self.get_point_position(q),
                        ) else {
                            return Self::unsupported_residual();
                        };
                        let tp = (pp.y - center.y).atan2(pp.x - center.x);
                        let tq = (pq.y - center.y).atan2(pq.x - center.x);
                        let tau = 2.0 * std::f64::consts::PI;
                        let sweep = if self.arc_ccw_of(rail) {
                            (tq - tp).rem_euclid(tau)
                        } else {
                            (tp - tq).rem_euclid(tau)
                        };
                        vec![radius * sweep - target_len]
                    }
                    _ => Self::unsupported_residual(),
                }
            }
            DimensionalConstraint::Curvature(target_k) => {
                // Two arities (SKETCH-DCM #45 Slice 7):
                //  - `[curve]` — constant-curvature entities only:
                //    κ − target with κ = 1/r (circle/arc), 0 (line).
                //  - `[curve, point]` — curvature AT the point's foot
                //    on the curve (traversal-signed for splines/arcs):
                //    the biomimetic "curvature value at a curve point"
                //    control.
                // Unsupported shapes refuse irreducibly.
                match entities {
                    [e] => match self.entity_curvature(e) {
                        Some(k) => vec![k - target_k],
                        None => Self::unsupported_residual(),
                    },
                    [curve, point @ EntityRef::Point(_)] => {
                        match self.curvature_at_point_foot(curve, point) {
                            Some((_, k)) => vec![k - target_k],
                            None => Self::unsupported_residual(),
                        }
                    }
                    _ => Self::unsupported_residual(),
                }
            }
            DimensionalConstraint::Slope(target_slope) => {
                // Slope of a line: dy/dx = target, written in the
                // division-free form dy − target·dx = 0 so the residual is
                // finite for vertical directions and drives the direction
                // to rotate rather than blow up.
                if entities.len() == 1 {
                    if let Some(dir) = self.get_line_direction(&entities[0]) {
                        vec![dir.y - target_slope * dir.x]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::AspectRatio(target_ratio) => {
                // width/height = target for a rectangle, or
                // semi_major/semi_minor = target for an ellipse, written
                // division-free as dim0 − target·dim1 = 0.
                if entities.len() == 1 {
                    let dims = self
                        .get_rectangle_dimensions(&entities[0])
                        .or_else(|| self.get_ellipse_axes(&entities[0]));
                    match dims {
                        Some((major, minor)) => vec![major - target_ratio * minor],
                        None => Self::unsupported_residual(),
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::CenterOfMass { x, y } => {
                // Centre of mass pinned to (x, y). Two residuals (Δx, Δy)
                // — matches `constraint_error_count` and the 2 DOF removed.
                if entities.len() == 1 {
                    if let Some(c) = self.entity_centroid(&entities[0]) {
                        vec![c.x - x, c.y - y]
                    } else {
                        vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                    }
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            // Offset-gap magnitude (SKETCH-DCM #45 Slice 6): pins the
            // scalar the `Offset` correspondence leaves free.
            DimensionalConstraint::OffsetDistance(target_gap) => {
                self.evaluate_offset_distance_constraint(*target_gap, entities)
            }
            // One-sided inequalities (SKETCH-DCM #45 Slice 6), enforced
            // active-set style: the residual is zero (inactive) while
            // the bound holds and equals the violation depth otherwise,
            // so Newton pushes the geometry exactly to the bound and no
            // further. The residual is C0 (kink at the bound); the
            // central-difference Jacobian sees a half-slope in the kink
            // cell, which still points into the feasible region — the
            // damped update converges onto the boundary from the
            // violated side. Inequalities remove ZERO DOF by design.
            DimensionalConstraint::MinDistance(bound) => {
                if entities.len() == 2 {
                    if let (Some(p1), Some(p2)) = (
                        self.get_point_position(&entities[0]),
                        self.get_point_position(&entities[1]),
                    ) {
                        vec![(bound - p1.distance_to(&p2)).max(0.0)]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            DimensionalConstraint::MaxDistance(bound) => {
                if entities.len() == 2 {
                    if let (Some(p1), Some(p2)) = (
                        self.get_point_position(&entities[0]),
                        self.get_point_position(&entities[1]),
                    ) {
                        vec![(p1.distance_to(&p2) - bound).max(0.0)]
                    } else {
                        Self::unsupported_residual()
                    }
                } else {
                    Self::unsupported_residual()
                }
            }
            // Recognised but not yet enforceable with a real equation:
            // moment of inertia needs region mass-property residuals
            // w.r.t. sketch DOFs (exact-mass-properties campaign). Emit
            // an irreducible residual so the solver refuses to claim a
            // solve — paired with `degrees_of_freedom_removed() == 0`.
            DimensionalConstraint::MomentOfInertia(_) => Self::unsupported_residual(),
        }
    }

    /// Get point position from entity state.
    ///
    /// Defined per KIND, and `None` for every kind that has no
    /// position:
    ///
    /// * a POINT is its own position;
    /// * a circle, arc, rectangle or ellipse contributes its CENTRE —
    ///   the legacy semantic where the leading two parameters served
    ///   as the entity's point-like position for `Coincident` /
    ///   `Distance` / `XCoordinate` / `YCoordinate`, and which
    ///   `sketch_ops::pattern_anchor` depends on when it ties a
    ///   pattern anchor to a legacy circle's centre with `Coincident`.
    ///   Shared-centre and endpoint-derived entities (SKETCH-DCM #45
    ///   Slice 1) route through `get_circle_center`, which reads the
    ///   shared point rather than a private copy;
    /// * a LINE, SPLINE or POLYLINE has NO point-like position and
    ///   returns `None`.
    ///
    /// That last arm is the fix. The old body read
    /// `parameters[0..2]` off ANY entity that had two parameters and
    /// fell back to `Point2d::ORIGIN` when it did not — so a
    /// `Coincident` against a spline silently pinned the point to the
    /// spline's first CONTROL POINT, and one against a derived
    /// segment (which owns no parameters at all) pinned it to the
    /// ORIGIN and then reported the constraint satisfied. Callers
    /// treat `None` as a refusal, never as a default.
    fn get_point_position(&self, entity: &EntityRef) -> Option<Point2d> {
        match entity {
            EntityRef::Point(_) => self.entity_state.get(entity).and_then(|state| {
                if state.parameters.len() >= 2 {
                    Some(Point2d::new(state.parameters[0], state.parameters[1]))
                } else {
                    None
                }
            }),
            EntityRef::Circle(_)
            | EntityRef::Arc(_)
            | EntityRef::Rectangle(_)
            | EntityRef::Ellipse(_) => self.get_circle_center(entity),
            EntityRef::Line(_) | EntityRef::Spline(_) | EntityRef::Polyline(_) => None,
        }
    }

    /// Endpoint refs when `entity` is a derived segment line.
    fn derived_segment_of(&self, entity: &EntityRef) -> Option<(EntityRef, EntityRef)> {
        self.entity_state
            .get(entity)
            .and_then(|state| state.derived_segment)
    }

    /// Center point ref when `entity` carries a shared center
    /// (circle or arc, SKETCH-DCM #45 Slice 1).
    fn derived_center_of(&self, entity: &EntityRef) -> Option<EntityRef> {
        self.entity_state
            .get(entity)
            .and_then(|state| state.derived_center)
    }

    /// `(start, end, center_offset)` when `entity` is an
    /// endpoint-derived arc (SKETCH-DCM #45 Slice 1).
    fn derived_arc_endpoints_of(&self, entity: &EntityRef) -> Option<(EntityRef, EntityRef, f64)> {
        self.entity_state.get(entity).and_then(|state| {
            let (start, end) = state.derived_arc_endpoints?;
            let t = *state.parameters.first()?;
            Some((start, end, t))
        })
    }

    /// Full derived geometry `(center, radius, start_angle, end_angle)`
    /// of an endpoint-derived arc, computed from the shared endpoint
    /// points' live state and the arc's single chord-offset parameter
    /// (see [`EntityState::arc_between`]).
    ///
    /// Returns `None` when the entity is not an endpoint-derived arc,
    /// an endpoint state is missing, or the chord is degenerate
    /// (endpoints coincident within `STRICT_TOLERANCE`) — callers
    /// degrade the affected residual/update rather than emit NaN.
    fn derived_arc_geometry(&self, entity: &EntityRef) -> Option<(Point2d, f64, f64, f64)> {
        let (start, end, t) = self.derived_arc_endpoints_of(entity)?;
        let s = self.get_point_position(&start)?;
        let e = self.get_point_position(&end)?;
        let chord = Vector2d::new(e.x - s.x, e.y - s.y);
        let chord_len = chord.magnitude();
        if chord_len < STRICT_TOLERANCE.distance() {
            return None;
        }
        let u = Vector2d::new(chord.x / chord_len, chord.y / chord_len);
        // Left-hand perpendicular of the chord direction.
        let perp = Vector2d::new(-u.y, u.x);
        let mid = Point2d::new((s.x + e.x) / 2.0, (s.y + e.y) / 2.0);
        let center = Point2d::new(mid.x + t * perp.x, mid.y + t * perp.y);
        let half_chord = chord_len / 2.0;
        let radius = (t * t + half_chord * half_chord).sqrt();
        let start_angle = normalize_angle_2pi(f64::atan2(s.y - center.y, s.x - center.x));
        let end_angle = normalize_angle_2pi(f64::atan2(e.y - center.y, e.x - center.x));
        Some((center, radius, start_angle, end_angle))
    }

    /// Get line direction from entity state.
    ///
    /// `None` for every non-LINE kind and for a malformed line state.
    /// The old body accepted any entity and answered
    /// `Vector2d::UNIT_X` whenever the parameter vector was shorter
    /// than four — so `Parallel` on two circles compared UNIT_X with
    /// UNIT_X, returned a zero cross product, and reported itself
    /// satisfied while `degrees_of_freedom_removed` still debited an
    /// angle. A direction that was never measured is not a direction;
    /// callers treat `None` as a refusal.
    fn get_line_direction(&self, entity: &EntityRef) -> Option<Vector2d> {
        if !matches!(entity, EntityRef::Line(_)) {
            return None;
        }
        if let Some((start, end)) = self.derived_segment_of(entity) {
            let a = self.get_point_position(&start)?;
            let b = self.get_point_position(&end)?;
            return Some(Vector2d::new(b.x - a.x, b.y - a.y));
        }
        self.entity_state.get(entity).and_then(|state| {
            if state.parameters.len() >= 4 {
                // Parameters: point.x, point.y, dir.x, dir.y
                Some(Vector2d::new(state.parameters[2], state.parameters[3]))
            } else {
                None
            }
        })
    }

    /// Single-valued angle residual between two line directions — the
    /// constraint "the signed rotation from `line1` to `line2` is
    /// `target_angle`".
    ///
    /// Form:
    /// ```text
    ///     r = d2_hat - R(θ)·d1_hat
    /// ```
    /// where `R(θ)` is rotation by `target_angle`. This is the single-valued
    /// vector form KittyCAD/ezpz adopted for `PointsAtAngle` (issue #244): a
    /// scalar residual built from the cross or dot product (`|d1 × d2|`,
    /// `sin(Δ − θ)`) vanishes at BOTH θ and θ+π, so a solve can slip to the
    /// antiparallel branch — the exact failure ezpz hit with its old
    /// `LinesAtAngle`. Comparing the full **unit** vectors makes the residual
    /// zero **only** when `d2` is `d1` rotated by exactly θ.
    ///
    /// ezpz scales their residual by `(|u| + |v|) / 2`, because their arms are
    /// point-to-point vectors whose lengths are real, pinned geometry — the
    /// prefactor then both scales the residual with the sketch and cancels the
    /// `1/|v|` from normalisation. We deliberately **do not** scale: our
    /// "arms" are line *direction* parameters with a free magnitude, so a
    /// magnitude prefactor would let the solver satisfy the constraint by
    /// collapsing a direction toward zero length instead of rotating it (the
    /// residual would shrink with `|d|` while the angle stayed wrong). The
    /// unit-difference form is invariant to `|d|`, so it cannot be cheated
    /// that way; because it is invariant, the magnitude column of the Jacobian
    /// is ~0 and the solver leaves `|d|` near its initial ~1, keeping the
    /// normalisation gradient bounded in practice.
    ///
    /// Returns two rows. They are rank 1 at the solution (both encode the one
    /// angular relation `∠d2 = ∠d1 + θ`), so the constraint removes exactly
    /// one DOF — consistent with `degrees_of_freedom_removed`. The
    /// rank-deficiency is absorbed by the Tikhonov fallback in
    /// [`solve_linear_system`].
    fn angle_residual(&self, line1: &EntityRef, line2: &EntityRef, target_angle: f64) -> Vec<f64> {
        let (Some(d1), Some(d2)) = (
            self.get_line_direction(line1),
            self.get_line_direction(line2),
        ) else {
            // No measured direction on one side — refuse across the
            // full 2-row budget rather than emit a satisfied-looking
            // zero pair.
            return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2];
        };
        let n1 = d1.magnitude();
        let n2 = d2.magnitude();
        // A zero-length direction has no defined angle; emit no pull rather
        // than a NaN from the division.
        if n1 < STRICT_TOLERANCE.distance() || n2 < STRICT_TOLERANCE.distance() {
            return vec![0.0, 0.0];
        }
        let d1_hat = Vector2d::new(d1.x / n1, d1.y / n1);
        let d2_hat = Vector2d::new(d2.x / n2, d2.y / n2);
        let (sin_t, cos_t) = target_angle.sin_cos();
        // R(θ) · d1_hat
        let r_d1 = Vector2d::new(
            d1_hat.x * cos_t - d1_hat.y * sin_t,
            d1_hat.x * sin_t + d1_hat.y * cos_t,
        );
        vec![d2_hat.x - r_d1.x, d2_hat.y - r_d1.y]
    }

    /// Get circle radius from entity state
    fn get_circle_radius(&self, entity: &EntityRef) -> Option<f64> {
        match entity {
            EntityRef::Circle(_) | EntityRef::Arc(_) => {
                // Shared-variable dispatch (SKETCH-DCM #45 Slice 1):
                // an endpoint-derived arc's radius is a function of
                // its shared points + chord offset; a shared-center
                // entity stores the radius as its FIRST parameter
                // (circle `[r]`, arc `[r, a0, a1]`).
                if self.derived_arc_endpoints_of(entity).is_some() {
                    return self.derived_arc_geometry(entity).map(|(_, r, _, _)| r);
                }
                if self.derived_center_of(entity).is_some() {
                    return self
                        .entity_state
                        .get(entity)
                        .and_then(|state| state.parameters.first().copied());
                }
                self.entity_state.get(entity).map(|state| {
                    if state.parameters.len() >= 3 {
                        // Parameters: center.x, center.y, radius
                        state.parameters[2]
                    } else {
                        1.0
                    }
                })
            }
            _ => None,
        }
    }

    /// Get circle center from entity state.
    ///
    /// Also returns the centres of `Rectangle` and `Ellipse` entities
    /// since both store `[center.x, center.y, ...]` in the same
    /// leading two parameter slots. This lets `Concentric`
    /// constraints work between any pair of
    /// {Circle, Arc, Rectangle, Ellipse} without dispatching on
    /// entity-kind combinations.
    fn get_circle_center(&self, entity: &EntityRef) -> Option<Point2d> {
        match entity {
            EntityRef::Circle(_)
            | EntityRef::Arc(_)
            | EntityRef::Rectangle(_)
            | EntityRef::Ellipse(_) => {
                // Shared-variable dispatch (SKETCH-DCM #45 Slice 1):
                // a shared center IS the referenced point; an
                // endpoint-derived arc's center is computed from its
                // shared points + chord offset. Both terminate — the
                // referenced entity is a Point, which has neither
                // derived field.
                if let Some(center_ref) = self.derived_center_of(entity) {
                    return self.get_point_position(&center_ref);
                }
                if self.derived_arc_endpoints_of(entity).is_some() {
                    return self.derived_arc_geometry(entity).map(|(c, _, _, _)| c);
                }
                self.entity_state.get(entity).and_then(|state| {
                    if state.parameters.len() >= 2 {
                        // Parameters: center.x, center.y, ...
                        Some(Point2d::new(state.parameters[0], state.parameters[1]))
                    } else {
                        None
                    }
                })
            }
            _ => None,
        }
    }

    /// Get rectangle (width, height) from entity state.
    ///
    /// Returns `None` for non-rectangle entities. Used by the `Equal`
    /// constraint evaluator to compare both scalar dimensions when
    /// equating two rectangles.
    fn get_rectangle_dimensions(&self, entity: &EntityRef) -> Option<(f64, f64)> {
        match entity {
            EntityRef::Rectangle(_) => self.entity_state.get(entity).and_then(|state| {
                if state.parameters.len() >= 4 {
                    // Parameters: center.x, center.y, width, height, rotation
                    Some((state.parameters[2], state.parameters[3]))
                } else {
                    None
                }
            }),
            _ => None,
        }
    }

    /// Get ellipse `(semi_major, semi_minor)` from entity state.
    ///
    /// Returns `None` for non-ellipse entities. Used by the `Equal`
    /// constraint evaluator to compare both axis lengths when
    /// equating two ellipses; rotation is independent and excluded.
    fn get_ellipse_axes(&self, entity: &EntityRef) -> Option<(f64, f64)> {
        match entity {
            EntityRef::Ellipse(_) => self.entity_state.get(entity).and_then(|state| {
                if state.parameters.len() >= 4 {
                    // Parameters: center.x, center.y, semi_major, semi_minor, rotation
                    Some((state.parameters[2], state.parameters[3]))
                } else {
                    None
                }
            }),
            _ => None,
        }
    }

    /// Enclosed area of a closed entity.
    ///
    /// Defined for the closed primitive kinds the solver stores with a
    /// size parameter: circle (`πr²`), rectangle (`w·h`), ellipse
    /// (`π·a·b`). Returns `None` for open/ambiguous kinds (point, line,
    /// arc, spline, polyline) so callers refuse rather than fabricate a
    /// zero residual for an entity that has no well-defined area here.
    fn entity_area(&self, entity: &EntityRef) -> Option<f64> {
        use std::f64::consts::PI;
        match entity {
            EntityRef::Circle(_) => self.get_circle_radius(entity).map(|r| PI * r * r),
            EntityRef::Rectangle(_) => self.get_rectangle_dimensions(entity).map(|(w, h)| w * h),
            EntityRef::Ellipse(_) => self.get_ellipse_axes(entity).map(|(a, b)| PI * a * b),
            _ => None,
        }
    }

    /// Perimeter (closed-boundary length) of a closed entity.
    ///
    /// Circle: `2πr`. Rectangle: `2(w+h)`. Ellipse: Ramanujan's second
    /// approximation `π[3(a+b) − √((3a+b)(a+3b))]` (relative error
    /// < 1e-5 for all eccentricities — well inside sketch tolerance).
    /// `None` for kinds without a closed boundary the solver can size.
    fn entity_perimeter(&self, entity: &EntityRef) -> Option<f64> {
        use std::f64::consts::PI;
        match entity {
            EntityRef::Circle(_) => self.get_circle_radius(entity).map(|r| 2.0 * PI * r),
            EntityRef::Rectangle(_) => self
                .get_rectangle_dimensions(entity)
                .map(|(w, h)| 2.0 * (w + h)),
            EntityRef::Ellipse(_) => self
                .get_ellipse_axes(entity)
                .map(|(a, b)| PI * (3.0 * (a + b) - ((3.0 * a + b) * (a + 3.0 * b)).sqrt())),
            _ => None,
        }
    }

    /// Length of a curve entity along its swept parameter.
    ///
    /// Arc: `r·|θ_end − θ_start|`. Circle (closed): `2πr`. `None` for
    /// kinds whose swept length the solver cannot evaluate from its
    /// stored parameters.
    fn entity_arc_length(&self, entity: &EntityRef) -> Option<f64> {
        use std::f64::consts::PI;
        match entity {
            EntityRef::Arc(_) => {
                let r = self.get_circle_radius(entity)?;
                let (start, end) = self.get_arc_angles(entity)?;
                Some(r * (end - start).abs())
            }
            EntityRef::Circle(_) => self.get_circle_radius(entity).map(|r| 2.0 * PI * r),
            _ => None,
        }
    }

    /// Signed curvature magnitude of an entity: `1/r` for circle/arc,
    /// `0` for a straight line. `None` for kinds with non-constant or
    /// undefined curvature (handled elsewhere or refused).
    fn entity_curvature(&self, entity: &EntityRef) -> Option<f64> {
        match entity {
            EntityRef::Circle(_) | EntityRef::Arc(_) => {
                self.get_circle_radius(entity).map(|r| 1.0 / r)
            }
            EntityRef::Line(_) => Some(0.0),
            _ => None,
        }
    }

    /// Centre of mass of a closed primitive. For circle, arc, rectangle
    /// and ellipse this is the stored centre (`get_circle_center`
    /// already unifies those layouts). `None` for kinds whose centroid
    /// the solver cannot read directly.
    fn entity_centroid(&self, entity: &EntityRef) -> Option<Point2d> {
        self.get_circle_center(entity)
    }

    /// The refusal residual for a recognised-but-unenforceable
    /// constraint. See [`UNSUPPORTED_CONSTRAINT_RESIDUAL`].
    fn unsupported_residual() -> Vec<f64> {
        vec![UNSUPPORTED_CONSTRAINT_RESIDUAL]
    }

    /// THE ordered walk over this solver's free parameters (Task 48).
    ///
    /// One column of the Jacobian per entry, in this order, and every
    /// consumer of that layout reads the SAME vector: the differentiation
    /// loop in [`Self::jacobian_with_columns`], the generic-position
    /// displacement in [`Self::perturbed_rank_scan`], and the Newton
    /// delta in [`Self::apply_updates`]. One function, not three
    /// enumerations that agree only as long as nothing about them
    /// drifts -- the same argument [`EntityState::free_params`] makes
    /// one level down, applied to the entities instead of to one
    /// entity's parameters.
    ///
    /// # Why the order is not the map's
    ///
    /// `entity_state` is a `DashMap` keyed on `EntityRef`, i.e. on a
    /// random v4 uuid, so its walk order is a hash order: stable within
    /// one run, arbitrary between two. Columns are not a listing key.
    /// [`scan_blocks`] projects each row onto the accumulated basis
    /// with a dot product summed IN COLUMN ORDER, and floating-point
    /// addition is not associative, so a permuted order moves the
    /// residual norm in its last bits and can carry a near-threshold
    /// row across the rank tolerance. The Newton step solves
    /// `JT.J dx = -JT.e` by Gaussian elimination with partial pivoting,
    /// and `JT.J` under a column permutation `P` is `P^T (JT.J) P`,
    /// whose pivot sequence -- and rounding -- is a different one. Both
    /// make the same sketch land on different bits in the next process,
    /// which is stronger than the certificate is allowed to promise.
    ///
    /// The key is [`EntityState::sequence`], the entity's insertion
    /// order within this solver. `(sequence, entity, index)` is the
    /// full key: the entity tie-breaks states that share a sequence,
    /// which is only reachable for states never passed through
    /// [`Self::add_entity`], and the parameter index orders one
    /// entity's own columns exactly as `free_params` yields them.
    ///
    /// Also a guard-release point: the returned descriptors are a
    /// SNAPSHOT, so the map's read guards are gone before a caller
    /// hands `get_mut` down to `perturb_parameter`. Holding an `iter()`
    /// guard across a `get_mut` on the same shard would deadlock.
    fn ordered_free_params(&self) -> Vec<FreeParameter> {
        let mut params: Vec<FreeParameter> = Vec::new();
        for entry in self.entity_state.iter() {
            let entity = *entry.key();
            let sequence = entry.value().sequence;
            for (index, value) in entry.value().free_params() {
                params.push(FreeParameter {
                    entity,
                    index,
                    value,
                    sequence,
                });
            }
        }
        params.sort_by(|a, b| {
            a.sequence
                .cmp(&b.sequence)
                .then_with(|| a.entity.cmp(&b.entity))
                .then_with(|| a.index.cmp(&b.index))
        });
        params
    }

    /// Compute Jacobian matrix
    fn compute_jacobian(&self) -> Vec<Vec<f64>> {
        self.jacobian_with_columns().0
    }

    /// The numerical Jacobian plus, per column, the entity that owns
    /// the free parameter that column differentiates against.
    ///
    /// The column map is what makes the block-diagonal rank scan
    /// possible: a block's columns are exactly the columns owned by
    /// its component's entities.
    ///
    /// Differentiation is SCOPED. Perturbing one parameter can only
    /// move the residuals of constraints in that parameter's own
    /// connected component -- every other constraint reads none of the
    /// perturbed entity's state, so its central difference is exactly
    /// `(e - e) / 2h = 0`. Evaluating only the component's constraints
    /// therefore writes the same matrix while replacing
    /// `params x rows` residual evaluations with the sum of the
    /// components' own. The scoped path is taken only when every
    /// evaluator returns exactly the residual count
    /// `constraint_error_count` declares for it; when any constraint
    /// disagrees the row layout below is not the one
    /// `compute_constraint_errors` produces, so the whole-system path
    /// runs instead and the matrix stays byte-identical to what it
    /// always was.
    fn jacobian_with_columns(&self) -> (Vec<Vec<f64>>, Vec<EntityRef>) {
        let mut row_start: Vec<usize> = Vec::with_capacity(self.constraints.len());
        let mut num_errors = 0usize;
        for c in &self.constraints {
            row_start.push(num_errors);
            num_errors += self.constraint_error_count(c);
        }

        // Numerical differentiation for now
        let h = 1e-8;

        let free_params = self.ordered_free_params();
        let num_params = free_params.len();
        let column_owner: Vec<EntityRef> = free_params.iter().map(|p| p.entity).collect();
        let mut jacobian = vec![vec![0.0; num_params]; num_errors];

        let scopes = self.differentiation_scopes();

        for (param_index, param) in free_params.iter().enumerate() {
            let (entity, i, original) = (&param.entity, &param.index, &param.value);
            let scope: &[usize] = match scopes.as_ref().and_then(|s| s.scope_of(entity)) {
                Some(indices) => indices,
                None => {
                    // Whole-system fallback: identical to the
                    // pre-scoping behaviour.
                    self.perturb_parameter(entity, *i, original + h);
                    let errors_plus = self.compute_constraint_errors();
                    self.perturb_parameter(entity, *i, original - h);
                    let errors_minus = self.compute_constraint_errors();
                    self.perturb_parameter(entity, *i, *original);
                    for (j, (ep, em)) in errors_plus.iter().zip(errors_minus.iter()).enumerate() {
                        if let Some(cell) = jacobian.get_mut(j).and_then(|r| r.get_mut(param_index))
                        {
                            *cell = (ep - em) / (2.0 * h);
                        }
                    }
                    continue;
                }
            };

            self.perturb_parameter(entity, *i, original + h);
            let plus: Vec<Vec<f64>> = scope
                .iter()
                .filter_map(|&k| self.constraints.get(k))
                .map(|c| self.evaluate_constraint_error(c))
                .collect();
            self.perturb_parameter(entity, *i, original - h);
            let minus: Vec<Vec<f64>> = scope
                .iter()
                .filter_map(|&k| self.constraints.get(k))
                .map(|c| self.evaluate_constraint_error(c))
                .collect();
            self.perturb_parameter(entity, *i, *original);

            for (n, &k) in scope.iter().enumerate() {
                let (Some(base), Some(ep_rows), Some(em_rows)) =
                    (row_start.get(k), plus.get(n), minus.get(n))
                else {
                    continue;
                };
                for (j, (ep, em)) in ep_rows.iter().zip(em_rows.iter()).enumerate() {
                    if let Some(cell) = jacobian
                        .get_mut(base + j)
                        .and_then(|r| r.get_mut(param_index))
                    {
                        *cell = (ep - em) / (2.0 * h);
                    }
                }
            }
        }

        (jacobian, column_owner)
    }

    /// Group entities and constraints into connected components, or
    /// `None` when the grouping cannot be trusted to describe the
    /// Jacobian's sparsity.
    ///
    /// `None` is returned when any evaluator's residual count differs
    /// from the `constraint_error_count` the row layout is built from
    /// -- the callers then fall back to the whole-system path rather
    /// than write rows at positions the flat error vector does not use.
    fn differentiation_scopes(&self) -> Option<ComponentScopes> {
        for c in &self.constraints {
            if self.evaluate_constraint_error(c).len() != self.constraint_error_count(c) {
                return None;
            }
        }
        let components = self.split_components();
        let mut entity_component: HashMap<EntityRef, usize> = HashMap::new();
        let mut component_constraints: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
        for (index, component) in components.iter().enumerate() {
            for e in &component.entities {
                entity_component.insert(*e, index);
            }
            if let Some(slot) = component_constraints.get_mut(index) {
                slot.extend(component.constraint_indices.iter().copied());
            }
        }
        // Every constraint must land in exactly one component; if the
        // decomposition ever leaves one out, the whole-system path is
        // the honest answer.
        let placed: usize = component_constraints.iter().map(|c| c.len()).sum();
        if placed != self.constraints.len() {
            return None;
        }
        Some(ComponentScopes {
            entity_component,
            component_constraints,
        })
    }

    /// Build the block-diagonal partition of the Jacobian: one block
    /// per CONSTRAINED connected component, owning that component's
    /// residual rows and its entities' parameter columns.
    ///
    /// A component with entities but no constraints owns no rows and
    /// therefore no block -- the block count is the number of
    /// constraint-bearing components, not the number of components.
    /// Falls back to a single whole-matrix block whenever the partition
    /// cannot be built.
    fn structural_blocks(
        &self,
        scopes: &ComponentScopes,
        column_owner: &[EntityRef],
        num_errors: usize,
    ) -> Vec<JacobianBlock> {
        let count = scopes.component_constraints.len();
        let mut rows: Vec<Vec<usize>> = vec![Vec::new(); count];
        let mut constraint_component: Vec<Option<usize>> = vec![None; self.constraints.len()];
        for (index, indices) in scopes.component_constraints.iter().enumerate() {
            for &k in indices {
                if let Some(slot) = constraint_component.get_mut(k) {
                    *slot = Some(index);
                }
            }
        }
        let mut row = 0usize;
        for (k, c) in self.constraints.iter().enumerate() {
            let n = self.constraint_error_count(c);
            let Some(Some(index)) = constraint_component.get(k).copied() else {
                return vec![Self::whole_matrix_block(num_errors, column_owner.len())];
            };
            for _ in 0..n {
                if let Some(slot) = rows.get_mut(index) {
                    slot.push(row);
                }
                row += 1;
            }
        }
        let mut cols: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (j, owner) in column_owner.iter().enumerate() {
            let Some(&index) = scopes.entity_component.get(owner) else {
                return vec![Self::whole_matrix_block(num_errors, column_owner.len())];
            };
            if let Some(slot) = cols.get_mut(index) {
                slot.push(j);
            }
        }
        rows.into_iter()
            .zip(cols)
            .filter(|(r, _)| !r.is_empty())
            .map(|(rows, cols)| JacobianBlock { rows, cols })
            .collect()
    }

    fn whole_matrix_block(num_errors: usize, num_params: usize) -> JacobianBlock {
        JacobianBlock {
            rows: (0..num_errors).collect(),
            cols: (0..num_params).collect(),
        }
    }

    /// Perturb a parameter for numerical differentiation
    fn perturb_parameter(&self, entity: &EntityRef, param_index: usize, value: f64) {
        if let Some(mut state) = self.entity_state.get_mut(entity) {
            state.parameters[param_index] = value;
        }
    }

    /// Build the per-row constraint-id map.
    ///
    /// Entry `i` of the returned vector is the id of the constraint
    /// whose residual occupies row `i` of the Jacobian / error vector.
    /// Each constraint contributes `constraint_error_count(c)`
    /// consecutive entries. Used by [`ConstraintSolver::diagnose`] to
    /// translate row-level rank analysis back into constraint-level
    /// redundancy / conflict verdicts.
    pub fn jacobian_row_owners(&self) -> Vec<ConstraintId> {
        let mut owners = Vec::new();
        for c in &self.constraints {
            let n = self.constraint_error_count(c);
            for _ in 0..n {
                owners.push(c.id);
            }
        }
        owners
    }

    /// Classify the current constraint set into independent,
    /// redundant, and conflicting constraints.
    ///
    /// Procedure:
    /// 1. Build the Jacobian `J` (numerical, central difference) and
    ///    the row-owner map.
    /// 2. Run row-wise modified Gram-Schmidt with a rank-revealing
    ///    tolerance: a row whose component orthogonal to the span of
    ///    previously-accepted rows has norm < `STRICT_TOLERANCE *
    ///    max(||row||, 1.0)` is classified as **linearly dependent**.
    /// 3. Group the dependence verdict by constraint: a constraint is
    ///    "dependent" iff *every* row it owns was dependent.
    /// 4. Split dependent constraints by post-solve residual:
    ///    - residual ≤ `self.tolerance` → `redundant`
    ///    - residual >  `self.tolerance` → `conflicts`
    ///
    /// Leaves solver parameters as it found them, but does TRANSIENTLY
    /// write them: when the first scan finds a dependent row, the
    /// generic-position pass displaces every free parameter, ranks, and
    /// restores. The restore is an RAII guard
    /// ([`ParameterRestore`]), so it also runs if the scan unwinds.
    /// The consequence for callers is that this method is NOT
    /// re-entrant against a concurrent reader of the same solver's
    /// `entity_state`: a reader observing mid-scan sees displaced
    /// geometry. Every caller in this crate owns a private diagnostic
    /// solver built for the call, so none is exposed.
    ///
    /// Calls `compute_constraint_errors` after the Gram-Schmidt pass so
    /// the residual classification reflects the *current* parameter
    /// state. Callers that want the residuals to reflect a converged
    /// solution should run `solve()` before `diagnose()`.
    pub fn diagnose(&self) -> ConstraintDiagnosis {
        let profile = self.rank_profile();
        self.diagnose_from(&profile)
    }

    /// Rank the constraint system at the sketch's own configuration
    /// and, when that scan finds a dependent row, again at a generic
    /// configuration.
    ///
    /// Dependence decided at generic position is what separates "this
    /// constraint says nothing new" from "this constraint's gradient
    /// happens to vanish where the sketch is standing". A full-rank
    /// actual scan cannot gain rank under perturbation, so the
    /// perturbation is skipped there and the profile carries the
    /// actual scan alone.
    pub(crate) fn rank_profile(&self) -> RankProfile {
        let actual = self.rank_scan();
        if !actual.has_dependent_rows() {
            return RankProfile {
                actual,
                generic: None,
            };
        }
        let mut best: Option<RankScan> = None;
        for round in 0..GENERIC_PERTURBATION_ROUNDS {
            if let Some(scan) = self.perturbed_rank_scan(round) {
                if best.as_ref().is_none_or(|b| scan.rank > b.rank) {
                    best = Some(scan);
                }
            }
        }
        // A perturbation can only ever reveal rank the configuration
        // was hiding, so a sample that ranks BELOW the actual scan is
        // noise and is discarded with it.
        let generic = best.filter(|scan| scan.rank >= actual.rank);
        RankProfile { actual, generic }
    }

    /// Rank the Jacobian at a deterministic displacement of every free
    /// parameter, restoring the state before returning.
    ///
    /// `None` when the displaced geometry produced a non-finite
    /// Jacobian entry -- a perturbation that walks a sketch into a
    /// degenerate evaluation says nothing about the generic rank, so
    /// the round is thrown away rather than trusted.
    fn perturbed_rank_scan(&self, round: u64) -> Option<RankScan> {
        note_rank_scan();
        // From here on the restore is owned by `Drop`, so it runs on
        // every exit from this function -- early return AND unwind.
        let restore = ParameterRestore {
            solver: self,
            saved: self.ordered_free_params(),
        };
        for param in &restore.saved {
            let seed = splitmix64(
                parameter_seed(param)
                    ^ (param.index as u64).wrapping_mul(0x0000_0100_0000_01B3)
                    ^ round.wrapping_mul(0x0000_5EED_0000_0001),
            );
            // Map the mixed bits onto [-1, 1), then scale by the
            // parameter's own magnitude so a coordinate of 1000 and a
            // sagitta of 0.01 are both nudged proportionally.
            let unit = ((seed >> 11) as f64) / ((1u64 << 53) as f64) * 2.0 - 1.0;
            let delta = unit * GENERIC_PERTURBATION * (1.0 + param.value.abs());
            self.perturb_parameter(&param.entity, param.index, param.value + delta);
        }

        let scanned = {
            let (jacobian, column_owner) = self.jacobian_with_columns();
            if jacobian
                .iter()
                .any(|row| row.iter().any(|v| !v.is_finite()))
            {
                None
            } else {
                let n_cols = jacobian.first().map(|r| r.len()).unwrap_or(0);
                let num_errors = jacobian.len();
                let blocks = match self.differentiation_scopes() {
                    Some(scopes) => self.structural_blocks(&scopes, &column_owner, num_errors),
                    None => vec![Self::whole_matrix_block(num_errors, n_cols)],
                };
                Some(scan_blocks(
                    &jacobian,
                    n_cols,
                    &blocks,
                    &self.jacobian_row_owners(),
                ))
            }
        };

        drop(restore);
        scanned
    }

    /// Run the rank-revealing scan of the Jacobian at the solver's
    /// CURRENT parameter state, block by block.
    ///
    /// Separated from [`ConstraintSolver::diagnose`] so a caller can
    /// ask "is anything linearly dependent here?" before deciding
    /// whether the residual classification is worth a Newton solve --
    /// a sketch whose rank equals its row count has nothing to
    /// classify, and `redundant` / `conflicts` are empty whatever the
    /// residuals say.
    pub(crate) fn rank_scan(&self) -> RankScan {
        note_rank_scan();
        let (jacobian, column_owner) = self.jacobian_with_columns();
        let n_cols = jacobian.first().map(|r| r.len()).unwrap_or(0);
        let num_errors = jacobian.len();
        if num_errors == 0 {
            return RankScan {
                row_independent: Vec::new(),
                rank: 0,
                rows: 0,
                row_owners: Vec::new(),
                block_ranks: Vec::new(),
            };
        }
        let blocks = match self.differentiation_scopes() {
            Some(scopes) => self.structural_blocks(&scopes, &column_owner, num_errors),
            None => vec![Self::whole_matrix_block(num_errors, n_cols)],
        };
        scan_blocks(&jacobian, n_cols, &blocks, &self.jacobian_row_owners())
    }

    /// Split the dependent rows of a completed [`RankScan`] into
    /// redundant and conflicting constraints using the CURRENT
    /// residuals.
    ///
    /// Callers that need a residual-accurate split run `solve()`
    /// between the scan and this call: the scan describes the
    /// configuration the sketch is in, the split describes whether a
    /// dependent constraint can be satisfied at all.
    pub(crate) fn diagnose_from(&self, profile: &RankProfile) -> ConstraintDiagnosis {
        let scan = profile.dependence();
        // Independence is read against the owners the SCAN saw;
        // residuals against the owners the solver has NOW. The two can
        // differ: a caller may solve between the scan and this call,
        // and `solve()` sorts `self.constraints` by priority in place.
        // Zipping the scan's flags against a freshly derived owner map
        // is the bug this split exists to prevent.
        let scan_owners = &scan.row_owners;
        let residual_owners = self.jacobian_row_owners();
        let residuals = self.compute_constraint_errors();
        if scan.rows == 0 || scan_owners.is_empty() {
            return ConstraintDiagnosis {
                redundant: Vec::new(),
                conflicts: Vec::new(),
                jacobian_rank: profile.actual_rank(),
                generic_rank: profile.generic_rank(),
                jacobian_rows: scan.rows,
                jacobian_blocks: scan.blocks(),
                block_ranks: scan.block_ranks.clone(),
            };
        }

        // Group by owning constraint id, preserving first-seen order
        // so the returned vectors are deterministic for any given
        // constraint ordering.
        let mut order: Vec<ConstraintId> = Vec::new();
        let mut all_dependent: HashMap<ConstraintId, bool> = HashMap::new();
        for (i, &owner) in scan_owners.iter().enumerate() {
            if !all_dependent.contains_key(&owner) {
                order.push(owner);
                all_dependent.insert(owner, true);
            }
            if scan.row_independent.get(i).copied().unwrap_or(false) {
                if let Some(v) = all_dependent.get_mut(&owner) {
                    *v = false;
                }
            }
        }
        let mut residual_sq: HashMap<ConstraintId, f64> = HashMap::new();
        for (i, &owner) in residual_owners.iter().enumerate() {
            let acc = residual_sq.entry(owner).or_insert(0.0);
            if let Some(r) = residuals.get(i) {
                *acc += r * r;
            }
        }

        // One-sided inequalities (SKETCH-DCM #45 Slice 6): a SATISFIED
        // inequality is inactive -- its residual and gradient are
        // identically zero -- so the rank scan always sees a dependent
        // zero row. That is not redundancy (the standing bound still
        // carries information); skip classification for inactive
        // inequalities. A VIOLATED dependent inequality (e.g. between
        // fully fixed geometry) still classifies as a conflict.
        let inequality_ids: std::collections::HashSet<ConstraintId> = self
            .constraints
            .iter()
            .filter(|c| c.constraint_type.is_inequality())
            .map(|c| c.id)
            .collect();

        let mut redundant = Vec::new();
        let mut conflicts = Vec::new();
        for cid in order {
            if all_dependent.get(&cid).copied().unwrap_or(false) {
                let mag = residual_sq.get(&cid).copied().unwrap_or(0.0).sqrt();
                if mag <= self.tolerance {
                    if !inequality_ids.contains(&cid) {
                        redundant.push(cid);
                    }
                } else {
                    conflicts.push(cid);
                }
            }
        }

        ConstraintDiagnosis {
            redundant,
            conflicts,
            jacobian_rank: profile.actual_rank(),
            generic_rank: profile.generic_rank(),
            jacobian_rows: scan.rows,
            jacobian_blocks: scan.blocks(),
            block_ranks: scan.block_ranks.clone(),
        }
    }

    /// Count error components for a constraint.
    ///
    /// Most constraints contribute a fixed number of residual rows
    /// driven only by their constraint variant. A small number depend
    /// on the entity kinds in `constraint.entities`:
    /// - `Equal` between two rectangles produces 2 residuals (width
    ///   diff + height diff); `Equal` between two ellipses produces
    ///   2 residuals (semi_major diff + semi_minor diff); every other
    ///   `Equal` pair produces 1.
    fn constraint_error_count(&self, constraint: &Constraint) -> usize {
        match &constraint.constraint_type {
            ConstraintType::Geometric(gc) => match gc {
                GeometricConstraint::Coincident => 2,
                GeometricConstraint::Parallel => 1,
                GeometricConstraint::Perpendicular => 1,
                GeometricConstraint::Horizontal => 1,
                GeometricConstraint::Vertical => 1,
                GeometricConstraint::Equal => {
                    if constraint.entities.len() == 2
                        && ((matches!(constraint.entities[0], EntityRef::Rectangle(_))
                            && matches!(constraint.entities[1], EntityRef::Rectangle(_)))
                            || (matches!(constraint.entities[0], EntityRef::Ellipse(_))
                                && matches!(constraint.entities[1], EntityRef::Ellipse(_))))
                    {
                        2
                    } else {
                        1
                    }
                }
                // The angle residual (`angle_residual`) is a 2-vector.
                GeometricConstraint::IntersectionAngle(_) => 2,
                // Centroid pins a point to a centre of mass: (Δx, Δy).
                GeometricConstraint::Centroid => 2,
                // Two-row residuals whose budgets were latently WRONG
                // (they fell through to the 1-row default, so the
                // Jacobian under-allocated and `compute_jacobian`
                // indexed out of bounds the first time one of these
                // was actually solved — exposed by the Slice-6 mirror
                // op minting `Symmetric`). Each matches its evaluator:
                // Concentric = center delta (Δx, Δy); Symmetric =
                // reflected-position delta (Δx, Δy); Midpoint =
                // midpoint delta (Δx, Δy); CurvatureContinuity (G2,
                // SKETCH-DCM #45 Slice 7) = tangency cross +
                // traversal-signed curvature match, refusals emitting
                // two refuse rows. SmoothTangent (G1) moved DOWN to
                // the 1-row default in Slice 7 — it is tangent
                // DIRECTION continuity only; the old second row
                // (tangent-magnitude match) was not G1 and reported
                // phantom violations on unequal segment lengths.
                GeometricConstraint::Concentric
                | GeometricConstraint::Midpoint
                | GeometricConstraint::CurvatureContinuity => 2,
                // Symmetric: 2 rows (reflected position) for the
                // generic arm; 4 for an ARC PAIR (reflected center +
                // reflected traversal-normalized angles — SKETCH-DCM
                // #45 follow-ups A) — must match
                // `evaluate_symmetric_arc_pair` exactly.
                GeometricConstraint::Symmetric => match constraint.entities.as_slice() {
                    [EntityRef::Arc(_), EntityRef::Arc(_), _] => 4,
                    _ => 2,
                },
                // Offset correspondence (SKETCH-DCM #45 Slice 6): 3 rows
                // for a line pair, 2 (concentric) for a circle/arc pair,
                // 1 refuse row otherwise — must match
                // `evaluate_offset_constraint` exactly.
                GeometricConstraint::Offset => match constraint.entities.as_slice() {
                    [EntityRef::Line(_), EntityRef::Line(_)] => 3,
                    [EntityRef::Circle(_) | EntityRef::Arc(_), EntityRef::Circle(_) | EntityRef::Arc(_)] => {
                        2
                    }
                    _ => 1,
                },
                // MultiTangent: one tangency row per trailing curve
                // (refuse rows keep the same budget) — must match
                // `evaluate_multitangent_constraint` exactly.
                GeometricConstraint::MultiTangent => {
                    constraint.entities.len().saturating_sub(1).max(1)
                }
                _ => 1,
            },
            // `DimensionalConstraint::Angle` shares the 2-vector angle
            // residual; `CenterOfMass` pins (x, y). Every other
            // dimensional constraint is scalar.
            ConstraintType::Dimensional(DimensionalConstraint::Angle(_))
            | ConstraintType::Dimensional(DimensionalConstraint::CenterOfMass { .. }) => 2,
            ConstraintType::Dimensional(_) => 1,
        }
    }

    /// Solve the normal-equations linear system used by Newton-Raphson:
    /// `(J^T·J) · dx = -J^T · errors`. When `J^T·J` is singular —
    /// which happens whenever the Jacobian is rank-deficient
    /// (under-constrained systems, redundant constraints, parallel
    /// constraint gradients) — Gaussian elimination fails. We then
    /// fall back to **Tikhonov regularisation**: add `λI` to the
    /// diagonal and re-solve. This gives the minimum-norm
    /// least-squares step, which is exactly the right behaviour for
    /// under-constrained sketches (the solver advances the
    /// parameters by the smallest amount that satisfies the active
    /// constraints, leaving the residual DOFs untouched).
    /// The weighted normal equations over the columns some row touches:
    /// `JᵀW²J` and `−JᵀW²e`, with `W` the priority row weights. `None`
    /// when no column is touched (nothing can move).
    fn normal_equations(
        &self,
        jacobian: &[Vec<f64>],
        errors: &[f64],
        weights: &[f64],
    ) -> Option<NormalEquations> {
        let n = jacobian.first()?.len();
        let m = jacobian.len();
        // Apply priority weights at the linear-solve layer: each
        // row k of J and each entry k of errors carries a weight
        // w_k = priority_weight(constraint_k.priority). The
        // weighted normal equations are
        //     (W·J)^T · (W·J) · dx = -(W·J)^T · (W·errors)
        //   = (J^T · W² · J) · dx = -J^T · W² · errors
        // so the entries of `J^T·J` and `J^T·errors` accumulate
        // with a `w² = w_k * w_k` factor. The convergence loop sees
        // unweighted residuals; weighting only biases the Newton
        // *step direction* toward satisfying higher-priority
        // constraints first.
        // Defensive: if priority_weights() yields fewer entries
        // than rows (should not happen — it iterates the same
        // constraints) fall back to a weight of 1.0 so we still
        // produce a meaningful step instead of indexing out of
        // bounds.
        let w_at = |k: usize| weights.get(k).copied().unwrap_or(1.0);

        // SKETCH-DCM #45 Slice 1 (drag honesty): restrict the normal
        // equations to the columns actually touched by at least one
        // residual row. A parameter with an all-zero Jacobian column
        // is structurally uninvolved in this iteration and its
        // minimum-norm step is exactly 0 — solving for it adds
        // nothing but singularity. Previously the FULL n×n system was
        // assembled, so J^T·J was singular whenever ANY such column
        // existed, and the trace-scaled Tikhonov λ (trace/n · 1e-8)
        // could then land below the Gaussian pivot threshold (1e-9) —
        // e.g. a Low-priority drag (weight 1e-3, squared to 1e-6 in
        // the trace) in a sketch containing any other unconstrained
        // entity — making the fallback fail too: the solver reported
        // `Unstable` and the dragged point never moved. Reducing
        // first keeps the solved block at its natural scale and
        // leaves untouched parameters untouched by construction.
        // (Central differences produce EXACT 0.0 entries for
        // uninvolved parameters, so the `!= 0.0` test is not a
        // tolerance judgement.)
        let involved: Vec<usize> = (0..n)
            .filter(|&col| jacobian.iter().any(|row| row[col] != 0.0))
            .collect();
        if involved.is_empty() {
            return None;
        }
        let nr = involved.len();

        // Compute J^T * W² * J over the involved columns.
        let mut jtj = vec![vec![0.0; nr]; nr];
        for (ri, &ci) in involved.iter().enumerate() {
            for (rj, &cj) in involved.iter().enumerate() {
                for k in 0..m {
                    let w2 = w_at(k) * w_at(k);
                    jtj[ri][rj] += w2 * jacobian[k][ci] * jacobian[k][cj];
                }
            }
        }

        // Compute -J^T * W² * errors over the involved columns.
        let mut jte = vec![0.0; nr];
        for (ri, &ci) in involved.iter().enumerate() {
            for j in 0..m {
                let w2 = w_at(j) * w_at(j);
                jte[ri] -= w2 * jacobian[j][ci] * errors[j];
            }
        }

        Some(NormalEquations {
            involved,
            a: jtj,
            rhs: jte,
        })
    }

    fn solve_linear_system(&self, jacobian: &[Vec<f64>], errors: &[f64]) -> Result<Vec<f64>, ()> {
        let n = jacobian[0].len();
        let m = jacobian.len();

        if m == 0 || n == 0 {
            return Ok(vec![0.0; n]);
        }
        let weights = self.priority_weights();
        let Some(NormalEquations {
            involved,
            a: mut jtj,
            rhs: jte,
        }) = self.normal_equations(jacobian, errors, &weights)
        else {
            return Ok(vec![0.0; n]);
        };
        let nr = involved.len();

        // First attempt: plain Gaussian elimination on J^T·J.
        // For well- and over-determined systems this is numerically
        // ideal — λ would only introduce shrinkage bias.
        let reduced = if let Ok(x) = self.gaussian_elimination(jtj.clone(), jte.clone()) {
            x
        } else {
            // Fallback: Tikhonov-regularised solve.
            // λ is scaled by the trace of J^T·J so it adapts to the
            // problem magnitude — a constant λ would over-regularise
            // small-residual systems and under-regularise large ones.
            //
            // FLOOR (SKETCH-DCM #45 Slice 7 — mechanism, not tuning):
            // the Gaussian elimination rejects pivots below
            // `STRICT_TOLERANCE` (1e-9) in ABSOLUTE terms, so a
            // trace-scaled λ below that floor makes the regularised
            // solve fail exactly where regularisation is needed most —
            // small-gradient rows (curvature-class residuals have
            // O(1e-2) gradients, giving trace/n·1e-8 ≈ 1e-13) and
            // low-weight soft rows (the Slice-1 report's documented
            // residual #5). Clamping λ to 10× the pivot threshold
            // guarantees the regularised diagonal clears rejection.
            // Only previously-FAILING solves change behaviour: any
            // system whose trace-scaled λ already exceeded the floor
            // takes the identical step it always took.
            let trace: f64 = (0..nr).map(|i| jtj[i][i]).sum();
            let lambda_floor = STRICT_TOLERANCE.distance() * 10.0;
            let lambda = if trace > 0.0 {
                ((trace / nr as f64) * 1e-8).max(lambda_floor)
            } else {
                lambda_floor
            };
            for (i, row) in jtj.iter_mut().enumerate() {
                row[i] += lambda;
            }
            self.gaussian_elimination(jtj, jte)?
        };

        // Scatter back: uninvolved columns take the exact
        // minimum-norm step of 0.
        let mut full = vec![0.0; n];
        for (ri, &ci) in involved.iter().enumerate() {
            full[ci] = reduced[ri];
        }
        Ok(full)
    }

    /// Gaussian elimination solver
    fn gaussian_elimination(&self, mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Result<Vec<f64>, ()> {
        let n = a.len();

        // Forward elimination
        for k in 0..n {
            // Find pivot
            let mut max_row = k;
            for i in (k + 1)..n {
                if a[i][k].abs() > a[max_row][k].abs() {
                    max_row = i;
                }
            }

            // Swap rows
            a.swap(k, max_row);
            b.swap(k, max_row);

            // Check for singular matrix
            if a[k][k].abs() < STRICT_TOLERANCE.distance() {
                return Err(());
            }

            // Eliminate below pivot
            for i in (k + 1)..n {
                let factor = a[i][k] / a[k][k];
                for j in k..n {
                    a[i][j] -= factor * a[k][j];
                }
                b[i] -= factor * b[k];
            }
        }

        // Back substitution
        let mut x = vec![0.0; n];
        for i in (0..n).rev() {
            x[i] = b[i];
            for j in (i + 1)..n {
                x[i] -= a[i][j] * x[j];
            }
            x[i] /= a[i][i];
        }

        Ok(x)
    }

    /// Apply parameter updates.
    ///
    /// `delta[k]` belongs to the parameter that owns Jacobian column
    /// `k`, so this consumes [`Self::ordered_free_params`] -- the same
    /// vector `jacobian_with_columns` laid the columns out from, not a
    /// second enumeration that could drift from it. Walking any other
    /// order applies each entity's step to a neighbour's parameter.
    ///
    /// Writes through `get_mut` per parameter (the `perturb_parameter`
    /// pattern) rather than cloning and re-inserting whole states: the
    /// snapshot already released the map's read guards, and the
    /// parameters written are pairwise distinct, so the write order
    /// cannot matter even though the read order does.
    fn apply_updates(&self, delta: &[f64], damping: f64) {
        for (param_index, param) in self.ordered_free_params().iter().enumerate() {
            let Some(step) = delta.get(param_index) else {
                // A short delta leaves the remaining parameters where
                // they are, exactly as the previous positional walk did.
                continue;
            };
            if let Some(mut state) = self.entity_state.get_mut(&param.entity) {
                if let Some(cell) = state.parameters.get_mut(param.index) {
                    *cell += damping * step;
                }
            }
        }
    }

    /// Get entity updates for result
    fn get_entity_updates(&self) -> HashMap<EntityRef, EntityUpdate> {
        let mut updates = HashMap::new();
        // Circles/arcs with shared refs (SKETCH-DCM #45 Slice 1) need
        // accessor calls that re-enter the entity map (to read the
        // shared points). Collect them during the iteration and
        // compute their updates AFTER the iterator guard is released
        // — never take a nested shard read while holding it.
        let mut derived_curves: Vec<EntityRef> = Vec::new();

        for entry in self.entity_state.iter() {
            let entity = *entry.key();
            let state = entry.value();

            let update = match entity {
                EntityRef::Point(_) => {
                    EntityUpdate::Point(Point2d::new(state.parameters[0], state.parameters[1]))
                }
                EntityRef::Line(_) => {
                    if state.derived_segment.is_some() {
                        // Derived segments own no parameters; their
                        // geometry is synced from the endpoint points
                        // by the sketch bridge after point updates
                        // land. Reading parameters[0..4] here would
                        // index an empty vec.
                        continue;
                    }
                    EntityUpdate::Line(
                        Point2d::new(state.parameters[0], state.parameters[1]),
                        Vector2d::new(state.parameters[2], state.parameters[3]),
                    )
                }
                EntityRef::Circle(_) => {
                    if state.derived_center.is_some() {
                        derived_curves.push(entity);
                        continue;
                    }
                    EntityUpdate::Circle(
                        Point2d::new(state.parameters[0], state.parameters[1]),
                        state.parameters[2],
                    )
                }
                EntityRef::Arc(_) => {
                    if state.derived_arc_endpoints.is_some() || state.derived_center.is_some() {
                        derived_curves.push(entity);
                        continue;
                    }
                    EntityUpdate::Arc(
                        Point2d::new(state.parameters[0], state.parameters[1]),
                        state.parameters[2],
                        state.parameters[3],
                        state.parameters[4],
                    )
                }
                EntityRef::Rectangle(_) => EntityUpdate::Rectangle(
                    Point2d::new(state.parameters[0], state.parameters[1]),
                    state.parameters[2],
                    state.parameters[3],
                    state.parameters[4],
                ),
                EntityRef::Ellipse(_) => EntityUpdate::Ellipse(
                    Point2d::new(state.parameters[0], state.parameters[1]),
                    state.parameters[2],
                    state.parameters[3],
                    state.parameters[4],
                ),
                EntityRef::Spline(_) => {
                    if state.derived_spline_cps.is_some() {
                        // Shared-CP splines own no parameters; the
                        // sketch bridge re-derives their geometry from
                        // the points' solved positions (single-writer
                        // sync, same contract as derived segments).
                        continue;
                    }
                    EntityUpdate::Parameters(state.parameters.clone())
                }
                EntityRef::Polyline(_) => EntityUpdate::Parameters(state.parameters.clone()),
            };

            updates.insert(entity, update);
        }

        // Shared-ref circles/arcs: geometry derives from the shared
        // points' SOLVED state (plus the entity's private scalars), so
        // by construction the written-back geometry cannot disagree
        // with the points. Missing point state or a degenerate chord
        // yields no update — the entity keeps its prior geometry
        // ("preserve identity, never poison the store").
        for entity in derived_curves {
            let update = match entity {
                EntityRef::Circle(_) => {
                    let (Some(center), Some(radius)) = (
                        self.get_circle_center(&entity),
                        self.get_circle_radius(&entity),
                    ) else {
                        continue;
                    };
                    EntityUpdate::Circle(center, radius)
                }
                EntityRef::Arc(_) => {
                    let (Some(center), Some(radius), Some((start_angle, end_angle))) = (
                        self.get_circle_center(&entity),
                        self.get_circle_radius(&entity),
                        self.get_arc_angles(&entity),
                    ) else {
                        continue;
                    };
                    EntityUpdate::Arc(center, radius, start_angle, end_angle)
                }
                _ => continue,
            };
            updates.insert(entity, update);
        }

        updates
    }

    /// Get constraint violations
    fn get_violations(&self) -> Vec<(ConstraintId, f64)> {
        let mut violations = Vec::new();

        for constraint in &self.constraints {
            let errors = self.evaluate_constraint_error(constraint);
            let error_magnitude = errors.iter().map(|e| e * e).sum::<f64>().sqrt();

            if error_magnitude > self.tolerance {
                violations.push((constraint.id, error_magnitude));
            }
        }

        violations
    }

    /// Evaluate tangent constraint between line and circle
    /// Two circles or arcs touching: the centres' distance equals the sum
    /// of the radii (touching from outside) or their difference (one
    /// inside the other).
    ///
    /// Each evaluation takes the case the current configuration is
    /// nearer, so a circle drawn inside another settles inside it and
    /// one drawn apart settles outside; near a solution the nearer case
    /// does not change, so the residual is smooth where Newton works.
    fn evaluate_round_tangent(&self, a: &EntityRef, b: &EntityRef) -> Vec<f64> {
        match (
            self.get_circle_center(a),
            self.get_circle_radius(a),
            self.get_circle_center(b),
            self.get_circle_radius(b),
        ) {
            (Some(ca), Some(ra), Some(cb), Some(rb)) => {
                let d = ca.distance_to(&cb);
                let outside = d - (ra + rb);
                let inside = d - (ra - rb).abs();
                vec![if outside.abs() <= inside.abs() {
                    outside
                } else {
                    inside
                }]
            }
            _ => Self::unsupported_residual(),
        }
    }

    /// Perpendicular distance from a point to a line's carrier.
    fn point_to_line_distance(&self, point: &EntityRef, line: &EntityRef) -> Option<f64> {
        let p = self.get_point_position(point)?;
        let origin = self.get_line_point(line)?;
        let dir = self.get_line_direction(line)?.normalize().ok()?;
        let v = Vector2d::from_points(&origin, &p);
        Some((v.x * dir.y - v.y * dir.x).abs())
    }

    fn evaluate_tangent_constraint(&self, entity1: &EntityRef, entity2: &EntityRef) -> Vec<f64> {
        // Get line point and direction
        let line_entity = if self.is_line(entity1) {
            entity1
        } else {
            entity2
        };
        let circle_entity = if self.is_circle(entity1) {
            entity1
        } else {
            entity2
        };

        if let (Some(line_point), Some(line_dir), Some(circle_center), Some(radius)) = (
            self.get_line_point(line_entity),
            self.get_line_direction(line_entity),
            self.get_circle_center(circle_entity),
            self.get_circle_radius(circle_entity),
        ) {
            // Vector from circle center to line point
            let cp = Vector2d::from_points(&circle_center, &line_point);

            // Distance from center to line should equal radius for tangency
            // Using formula: |cp - (cp·d)d| = r where d is unit line direction
            let d_unit = line_dir.normalize().unwrap_or(Vector2d::UNIT_X);
            let proj = cp.dot(&d_unit);
            let offset = d_unit.scale(proj);
            let perp_vec = cp.sub(&offset);
            let perp_dist = perp_vec.magnitude();

            vec![perp_dist - radius]
        } else {
            Self::unsupported_residual()
        }
    }

    /// Segment endpoints of a shared-endpoint (derived) line, in the
    /// stored (start, end) order. `None` for legacy point+direction
    /// lines — they carry no bounded extent, so correspondence-style
    /// constraints (`Offset`) refuse them.
    fn get_segment_endpoints(&self, entity: &EntityRef) -> Option<(Point2d, Point2d)> {
        let (start, end) = self.derived_segment_of(entity)?;
        Some((
            self.get_point_position(&start)?,
            self.get_point_position(&end)?,
        ))
    }

    /// Offset-pair correspondence residual (SKETCH-DCM #45 Slice 6).
    ///
    /// Line pair `[A, B]` (both shared-endpoint segments): B is the
    /// parallel-curve of A when each endpoint of B sits perpendicular
    /// off the matching endpoint of A by one COMMON gap:
    ///
    /// ```text
    ///   r1 = (B.start − A.start) · d̂A      (perpendicular correspondence)
    ///   r2 = (B.end   − A.end)   · d̂A
    ///   r3 = ((B.start − A.start) − (B.end − A.end)) · n̂A   (common gap)
    /// ```
    ///
    /// Three rows, removing 3 DOF — the gap magnitude itself stays
    /// free (that is `OffsetDistance`'s scalar). Circle/arc pair: the
    /// offset of a circle is the concentric circle, so the residual is
    /// the center delta (2 rows); the radial gap stays free.
    ///
    /// Any other pairing (or a legacy unbounded line) has no defined
    /// correspondence and emits the irreducible refuse residual in
    /// EVERY row the constraint budgets — never a silent zero.
    fn evaluate_offset_constraint(&self, entities: &[EntityRef]) -> Vec<f64> {
        match entities {
            [a @ EntityRef::Line(_), b @ EntityRef::Line(_)] => {
                let (Some((a_start, a_end)), Some((b_start, b_end))) =
                    (self.get_segment_endpoints(a), self.get_segment_endpoints(b))
                else {
                    return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 3];
                };
                let dir = Vector2d::from_points(&a_start, &a_end);
                let Some(d_hat) = dir.normalize().ok() else {
                    // Degenerate source segment: no direction to
                    // correspond against — refuse.
                    return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 3];
                };
                let n_hat = Vector2d::new(-d_hat.y, d_hat.x);
                let ds = Vector2d::from_points(&a_start, &b_start);
                let de = Vector2d::from_points(&a_end, &b_end);
                vec![
                    ds.dot(&d_hat),
                    de.dot(&d_hat),
                    ds.dot(&n_hat) - de.dot(&n_hat),
                ]
            }
            [a @ (EntityRef::Circle(_) | EntityRef::Arc(_)), b @ (EntityRef::Circle(_) | EntityRef::Arc(_))] => {
                if let (Some(c1), Some(c2)) = (self.get_circle_center(a), self.get_circle_center(b))
                {
                    vec![c1.x - c2.x, c1.y - c2.y]
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            _ => Self::unsupported_residual(),
        }
    }

    /// Offset-gap magnitude residual (SKETCH-DCM #45 Slice 6): pins
    /// the one scalar [`Self::evaluate_offset_constraint`] leaves
    /// free. Line pair: |perpendicular distance from B's midpoint to
    /// A's carrier| − gap (side-agnostic — the op that minted the
    /// constraint chose the side; the constraint maintains the
    /// magnitude). Circle/arc pair: |r_A − r_B| − gap. Unsupported
    /// pairings refuse.
    fn evaluate_offset_distance_constraint(
        &self,
        target_gap: f64,
        entities: &[EntityRef],
    ) -> Vec<f64> {
        match entities {
            [a @ EntityRef::Line(_), b @ EntityRef::Line(_)] => {
                let (Some((a_start, a_end)), Some((b_start, b_end))) =
                    (self.get_segment_endpoints(a), self.get_segment_endpoints(b))
                else {
                    return Self::unsupported_residual();
                };
                let dir = Vector2d::from_points(&a_start, &a_end);
                let Some(d_hat) = dir.normalize().ok() else {
                    return Self::unsupported_residual();
                };
                let mid_b = b_start.midpoint(&b_end);
                let to_mid = Vector2d::from_points(&a_start, &mid_b);
                vec![to_mid.cross(&d_hat).abs() - target_gap]
            }
            [a @ (EntityRef::Circle(_) | EntityRef::Arc(_)), b @ (EntityRef::Circle(_) | EntityRef::Arc(_))] => {
                if let (Some(r1), Some(r2)) = (self.get_circle_radius(a), self.get_circle_radius(b))
                {
                    vec![(r1 - r2).abs() - target_gap]
                } else {
                    Self::unsupported_residual()
                }
            }
            _ => Self::unsupported_residual(),
        }
    }

    /// MultiTangent residual (SKETCH-DCM #45 Slice 6): entities are
    /// `[line, curve1, …, curveN]` — the line is simultaneously
    /// tangent to every trailing circle/arc (one tangency row per
    /// curve, each identical in form to [`Self::evaluate_tangent_constraint`]).
    /// Any other shape (no leading line, non-circular curves, fewer
    /// than two entities) refuses across the full row budget.
    fn evaluate_multitangent_constraint(&self, entities: &[EntityRef]) -> Vec<f64> {
        let rows = entities.len().saturating_sub(1).max(1);
        match entities {
            [line @ EntityRef::Line(_), rest @ ..]
                if !rest.is_empty()
                    && rest
                        .iter()
                        .all(|e| matches!(e, EntityRef::Circle(_) | EntityRef::Arc(_))) =>
            {
                rest.iter()
                    .flat_map(|curve| self.evaluate_tangent_constraint(line, curve))
                    .collect()
            }
            _ => vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; rows],
        }
    }

    /// Evaluate equal constraint between entities
    fn evaluate_equal_constraint(&self, entity1: &EntityRef, entity2: &EntityRef) -> Vec<f64> {
        // Compare appropriate dimensions based on entity types
        match (entity1, entity2) {
            (EntityRef::Line(_), EntityRef::Line(_)) => {
                // Equal line lengths
                if let (Some(len1), Some(len2)) =
                    (self.get_line_length(entity1), self.get_line_length(entity2))
                {
                    vec![len1 - len2]
                } else {
                    Self::unsupported_residual()
                }
            }
            (EntityRef::Circle(_), EntityRef::Circle(_))
            | (EntityRef::Arc(_), EntityRef::Arc(_))
            | (EntityRef::Circle(_), EntityRef::Arc(_))
            | (EntityRef::Arc(_), EntityRef::Circle(_)) => {
                // Equal radii — including MIXED circle/arc pairs
                // (SKETCH-DCM #45 follow-ups A): trim re-application
                // retargets a circle's Equal onto the surviving arc,
                // and a silent-zero row for the mixed pair would fake
                // a maintained radius chain.
                if let (Some(r1), Some(r2)) = (
                    self.get_circle_radius(entity1),
                    self.get_circle_radius(entity2),
                ) {
                    vec![r1 - r2]
                } else {
                    Self::unsupported_residual()
                }
            }
            (EntityRef::Rectangle(_), EntityRef::Rectangle(_)) => {
                // Equal dimensions: both width AND height must match.
                // Equating only the area or only one dimension would
                // leave one DOF un-pinned, which would surprise users
                // who expect "same rectangle shape". The 2-residual
                // shape is reported by `constraint_error_count` so the
                // Jacobian allocates the right row budget.
                if let (Some((w1, h1)), Some((w2, h2))) = (
                    self.get_rectangle_dimensions(entity1),
                    self.get_rectangle_dimensions(entity2),
                ) {
                    vec![w1 - w2, h1 - h2]
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            (EntityRef::Ellipse(_), EntityRef::Ellipse(_)) => {
                // Equal axes: both semi_major AND semi_minor must
                // match. Rotation is independent, matching the
                // rectangle convention — two ellipses are "equal"
                // when they have the same shape, regardless of how
                // they are oriented on the sketch plane. The 2-residual
                // shape is reported by `constraint_error_count` so the
                // Jacobian allocates the right row budget.
                if let (Some((a1, b1)), Some((a2, b2))) = (
                    self.get_ellipse_axes(entity1),
                    self.get_ellipse_axes(entity2),
                ) {
                    vec![a1 - a2, b1 - b2]
                } else {
                    vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
                }
            }
            _ => Self::unsupported_residual(),
        }
    }

    /// Arc-pair symmetry (SKETCH-DCM #45 follow-ups A — the
    /// legacy-arc mirror's maintenance): 4 rows — reflected CENTER
    /// (Δx, Δy) plus reflected traversal-normalized ANGLE
    /// correspondence. Reflection about the axis at angle α maps
    /// θ → 2α − θ and reverses orientation, so the image's
    /// CCW-normalized start pairs with the source's CCW-normalized
    /// END:
    ///
    /// ```text
    ///   m_start − (2α − s_end)   ≡ 0   (mod 2π, wrapped to (−π, π])
    ///   m_end   − (2α − s_start) ≡ 0
    /// ```
    ///
    /// α and α + π describe the same reflection — the wrap absorbs
    /// the 2π. Together with the `Equal` radius the mirror op mints,
    /// these rows pin all 5 parameters of a legacy center-angle arc,
    /// so a legacy-arc mirror is MAINTAINED, not a one-shot copy.
    /// Missing state degrades to zero rows (standard evaluator
    /// convention); the row budget is 4
    /// (`constraint_error_count`).
    fn evaluate_symmetric_arc_pair(
        &self,
        a: &EntityRef,
        b: &EntityRef,
        axis: &EntityRef,
    ) -> Vec<f64> {
        use std::f64::consts::{PI, TAU};
        let (Some(axis_point), Some(axis_dir)) =
            (self.get_line_point(axis), self.get_line_direction(axis))
        else {
            return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 4];
        };
        let Ok(axis_unit) = axis_dir.normalize() else {
            return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 4];
        };
        let axis_normal = Vector2d::new(-axis_unit.y, axis_unit.x);
        let (Some(ca), Some(cb)) = (self.get_circle_center(a), self.get_circle_center(b)) else {
            return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 4];
        };
        let d = Vector2d::from_points(&axis_point, &ca).dot(&axis_normal);
        let reflected = Point2d::new(
            ca.x - 2.0 * d * axis_normal.x,
            ca.y - 2.0 * d * axis_normal.y,
        );
        let mut rows = vec![cb.x - reflected.x, cb.y - reflected.y];
        let (Some((a0, a1)), Some((b0, b1))) = (self.get_arc_angles(a), self.get_arc_angles(b))
        else {
            rows.extend([0.0, 0.0]);
            return rows;
        };
        let (s_start, s_end) = if self.arc_ccw_of(a) {
            (a0, a1)
        } else {
            (a1, a0)
        };
        let (m_start, m_end) = if self.arc_ccw_of(b) {
            (b0, b1)
        } else {
            (b1, b0)
        };
        let alpha = axis_unit.y.atan2(axis_unit.x);
        let wrap = |x: f64| {
            let r = x.rem_euclid(TAU);
            if r > PI {
                r - TAU
            } else {
                r
            }
        };
        rows.push(wrap(m_start - (2.0 * alpha - s_end)));
        rows.push(wrap(m_end - (2.0 * alpha - s_start)));
        rows
    }

    /// Evaluate symmetric constraint
    fn evaluate_symmetric_constraint(
        &self,
        entity1: &EntityRef,
        entity2: &EntityRef,
        axis: &EntityRef,
    ) -> Vec<f64> {
        // Arc pairs take the 4-row arm (center + angle correspondence)
        // — see `evaluate_symmetric_arc_pair`.
        if let (EntityRef::Arc(_), EntityRef::Arc(_)) = (entity1, entity2) {
            return self.evaluate_symmetric_arc_pair(entity1, entity2, axis);
        }
        // Get axis line parameters
        if let (Some(axis_point), Some(axis_dir)) =
            (self.get_line_point(axis), self.get_line_direction(axis))
        {
            // The reflection formula needs a UNIT normal: with a raw
            // direction the offset scales by |axis_dir|², which is
            // silently correct only for legacy unit-direction lines.
            // A derived-segment axis (direction = end − start, length
            // = the segment's length) produced reflections scaled by
            // length² — exposed by the Slice-6 mirror op, which mints
            // Symmetric against construction segment axes.
            let Ok(axis_unit) = axis_dir.normalize() else {
                // Degenerate axis: no defined reflection, no pull.
                return vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2];
            };
            let axis_normal = Vector2d::new(-axis_unit.y, axis_unit.x); // Perpendicular to axis

            // Get positions of entities to be made symmetric
            if let (Some(p1), Some(p2)) = (
                self.get_point_position(entity1),
                self.get_point_position(entity2),
            ) {
                // Reflect p1 across axis to get expected p2 position
                let to_p1 = Vector2d::from_points(&axis_point, &p1);
                let dist_to_axis = to_p1.dot(&axis_normal);
                let offset = axis_normal.scale(2.0 * dist_to_axis);
                let reflected = Point2d::new(p1.x - offset.x, p1.y - offset.y);

                vec![p2.x - reflected.x, p2.y - reflected.y]
            } else {
                vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
            }
        } else {
            vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
        }
    }

    /// Evaluate point on curve constraint
    fn evaluate_point_on_curve(
        &self,
        point_entity: &EntityRef,
        curve_entity: &EntityRef,
    ) -> Vec<f64> {
        let point = self.get_point_position(point_entity);

        match curve_entity {
            EntityRef::Line(_) => {
                if let (Some(p), Some(line_point), Some(line_dir)) = (
                    point,
                    self.get_line_point(curve_entity),
                    self.get_line_direction(curve_entity),
                ) {
                    // Point should lie on line: (p - line_point) × line_dir = 0
                    let to_point = Vector2d::from_points(&line_point, &p);
                    vec![to_point.cross(&line_dir)]
                } else {
                    Self::unsupported_residual()
                }
            }
            // Circle AND arc carriers (SKETCH-DCM #45 Slice 6 added
            // the arc arm — trim/extend mint PointOnCurve against
            // whatever entity the cutter was, and a silent zero row
            // for arcs would fake the maintained contact): point at
            // radius distance from the (possibly derived) center.
            EntityRef::Circle(_) | EntityRef::Arc(_) => {
                if let (Some(p), Some(center), Some(radius)) = (
                    point,
                    self.get_circle_center(curve_entity),
                    self.get_circle_radius(curve_entity),
                ) {
                    // Point should be at radius distance from center
                    let dist = Vector2d::from_points(&center, &p).magnitude();
                    vec![dist - radius]
                } else {
                    Self::unsupported_residual()
                }
            }
            EntityRef::Spline(_) => {
                // Project p onto the spline and return the *signed*
                // perpendicular distance: (p − foot) × tangent / |tangent|.
                // The sign comes from the cross-product direction so the
                // residual is monotonic through zero, which is what the
                // Newton-Raphson loop needs to converge (an unsigned
                // distance has a non-differentiable cusp at the
                // solution).
                //
                // Dispatch on weights metadata: NURBS uses native
                // rational closest_point + tangent; B-Spline uses
                // the non-rational path. Projecting NURBS weights
                // away (via `to_bspline`) would change the curve and
                // drive the foot to the wrong place — see
                // `spline2d::NurbsCurve2d::to_bspline` doc.
                let p = match point {
                    Some(p) => p,
                    None => return Self::unsupported_residual(),
                };
                // Foot precision matters (SKETCH-DCM #45 Slice 7): the
                // coarse scan + damped refinement inside
                // `closest_point` can leave the foot ~1e-3 off in
                // parameter, and a wrong foot makes the SIGNED
                // perpendicular residual read near-zero for a point
                // that is visibly off the curve (the offset hides in
                // the along-tangent component). `spline_foot` polishes
                // the stationarity condition with exact derivatives.
                let (foot, tangent_res) = {
                    let geometry = match self.get_spline2d(curve_entity) {
                        Some(g) => g,
                        None => return Self::unsupported_residual(),
                    };
                    let (foot, u) = match spline_foot(&geometry, &p) {
                        Some(pair) => pair,
                        None => return Self::unsupported_residual(),
                    };
                    let tangent = geometry.derivatives2(u).map(|(_, d1, _)| d1).map_err(|e| e);
                    (foot, tangent)
                };
                let foot_to_p = Vector2d::from_points(&foot, &p);
                let tangent = match tangent_res {
                    Ok(t) => t,
                    Err(_) => return vec![foot_to_p.magnitude()],
                };
                let tan_len = tangent.magnitude();
                if tan_len < STRICT_TOLERANCE.distance() {
                    // Degenerate tangent (e.g. evaluated at a coincident
                    // knot) — fall back to unsigned distance. Direction
                    // is undefined here, so signedness adds no
                    // information.
                    return vec![foot_to_p.magnitude()];
                }
                vec![foot_to_p.cross(&tangent) / tan_len]
            }
            EntityRef::Polyline(_) => {
                // Project p onto the polyline and return the signed
                // perpendicular distance against the closest segment's
                // tangent: `(p − foot) × seg_dir / |seg_dir|`. Sign
                // comes from the cross-product direction so the
                // residual is monotonic through zero, matching the
                // spline path (an unsigned distance has a
                // non-differentiable cusp at the solution which
                // breaks Newton-Raphson convergence). At the
                // vertex-bend ridge (two segments equidistant) the
                // function is continuous but not smooth — same
                // limitation as a polyline geometrically has.
                let p = match point {
                    Some(p) => p,
                    None => return Self::unsupported_residual(),
                };
                let polyline = match self.get_polyline2d(curve_entity) {
                    Some(pl) => pl,
                    None => return Self::unsupported_residual(),
                };
                let (foot, seg_idx, _t) = polyline.closest_point(&p);
                let segment = match polyline.segment(seg_idx) {
                    Some(s) => s,
                    None => return vec![Vector2d::from_points(&foot, &p).magnitude()],
                };
                let seg_dir = Vector2d::from_points(&segment.start, &segment.end);
                let seg_len = seg_dir.magnitude();
                let foot_to_p = Vector2d::from_points(&foot, &p);
                if seg_len < STRICT_TOLERANCE.distance() {
                    // Degenerate segment (shouldn't happen — Polyline2d
                    // rejects coincident consecutive vertices on
                    // construction) — fall back to unsigned distance.
                    return vec![foot_to_p.magnitude()];
                }
                vec![foot_to_p.cross(&seg_dir) / seg_len]
            }
            _ => Self::unsupported_residual(),
        }
    }

    /// Reconstruct a [`BSpline2d`] from the entity state when `entity`
    /// is a non-rational B-spline; `None` for NURBS (use
    /// [`ConstraintSolver::get_nurbs_curve2d`]) and every other kind.
    ///
    /// Reads control points as consecutive `(x, y)` pairs from
    /// `state.parameters` and pairs them with the structural
    /// `(degree, knots)` carried in `state.spline`. Any inconsistency
    /// (odd parameter length, wrong knot count, validation failure on
    /// `BSpline2d::new`) returns `None`, leaving the caller to fall
    /// back to a zero residual rather than panic.
    fn get_bspline2d(&self, entity: &EntityRef) -> Option<BSpline2d> {
        if !matches!(entity, EntityRef::Spline(_)) {
            return None;
        }
        // Clone the pinned metadata out and DROP the guard before the
        // shared-CP dispatch re-enters the map for the point entities.
        let meta = self.entity_state.get(entity)?.spline.clone()?;
        if meta.weights.is_some() {
            return None;
        }
        let control_points = self.spline_control_point_positions(entity)?;
        BSpline2d::new(meta.degree, control_points, meta.knots).ok()
    }

    /// Reconstruct a [`NurbsCurve2d`] from the entity state when
    /// `entity` is a rational NURBS curve; `None` for B-splines (use
    /// [`ConstraintSolver::get_bspline2d`]) and every other kind.
    ///
    /// Same control-point unpacking as [`Self::get_bspline2d`]; in
    /// addition the weights vector length must match the
    /// control-point count, otherwise `None` is returned (degrades
    /// the residual to zero rather than panicking).
    fn get_nurbs_curve2d(&self, entity: &EntityRef) -> Option<NurbsCurve2d> {
        if !matches!(entity, EntityRef::Spline(_)) {
            return None;
        }
        // Same guard discipline as `get_bspline2d`: metadata cloned
        // out before the shared-CP point reads.
        let meta = self.entity_state.get(entity)?.spline.clone()?;
        let weights = meta.weights?;
        let control_points = self.spline_control_point_positions(entity)?;
        if weights.len() != control_points.len() {
            return None;
        }
        NurbsCurve2d::new(meta.degree, control_points, weights, meta.knots).ok()
    }

    /// Live control-point positions of a spline entity: the referenced
    /// points' state for a shared-CP spline (SKETCH-DCM #45 Slice 7),
    /// the entity's own `[x0, y0, x1, y1, …]` parameter pack otherwise.
    /// `None` when any shared point is missing (the residual degrades
    /// to zero for the iteration — "preserve identity, never poison").
    fn spline_control_point_positions(&self, entity: &EntityRef) -> Option<Vec<Point2d>> {
        let derived = self
            .entity_state
            .get(entity)
            .and_then(|s| s.derived_spline_cps.clone());
        if let Some(refs) = derived {
            let mut cps = Vec::with_capacity(refs.len());
            for r in &refs {
                cps.push(self.get_point_position(r)?);
            }
            return Some(cps);
        }
        let state = self.entity_state.get(entity)?;
        control_points_from_parameters(&state.parameters)
    }

    /// Reconstruct a [`Polyline2d`] from the entity state when
    /// `entity` is a polyline; `None` for every other kind.
    ///
    /// Reads vertices as consecutive `(x, y)` pairs from
    /// `state.parameters` and pairs them with the `is_closed` flag
    /// carried in `state.polyline`. Any inconsistency (odd parameter
    /// length, validation failure on `Polyline2d::new`, e.g.
    /// coincident consecutive vertices that the solver drifted into)
    /// returns `None`, leaving the caller to fall back to a zero
    /// residual rather than panic.
    fn get_polyline2d(&self, entity: &EntityRef) -> Option<Polyline2d> {
        if !matches!(entity, EntityRef::Polyline(_)) {
            return None;
        }
        let state = self.entity_state.get(entity)?;
        let meta = state.polyline.as_ref()?;
        let vertices = control_points_from_parameters(&state.parameters)?;
        if vertices.len() < 2 {
            return None;
        }
        Polyline2d::new(vertices, meta.is_closed).ok()
    }

    /// `true` iff `entity` is a spline carrying NURBS weights.
    /// Drives the dispatch in
    /// [`Self::evaluate_point_on_curve`]; returns `false` for
    /// B-splines and every non-spline kind.
    fn is_spline_rational(&self, entity: &EntityRef) -> bool {
        if !matches!(entity, EntityRef::Spline(_)) {
            return false;
        }
        let Some(state) = self.entity_state.get(entity) else {
            return false;
        };
        state
            .spline
            .as_ref()
            .and_then(|m| m.weights.as_ref())
            .is_some()
    }

    /// Evaluate midpoint constraint
    fn evaluate_midpoint_constraint(
        &self,
        point_entity: &EntityRef,
        line_entity: &EntityRef,
    ) -> Vec<f64> {
        if let (Some(p), Some(line_start), Some(line_end)) = (
            self.get_point_position(point_entity),
            self.get_line_start(line_entity),
            self.get_line_end(line_entity),
        ) {
            // Point should be at midpoint of line
            let midpoint = line_start.midpoint(&line_end);
            vec![p.x - midpoint.x, p.y - midpoint.y]
        } else {
            vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]
        }
    }

    /// Evaluate collinear constraint for three points
    fn evaluate_collinear_constraint(
        &self,
        p1: &EntityRef,
        p2: &EntityRef,
        p3: &EntityRef,
    ) -> Vec<f64> {
        if let (Some(pt1), Some(pt2), Some(pt3)) = (
            self.get_point_position(p1),
            self.get_point_position(p2),
            self.get_point_position(p3),
        ) {
            // Three points are collinear if cross product is zero
            let v1 = Vector2d::from_points(&pt1, &pt2);
            let v2 = Vector2d::from_points(&pt1, &pt3);
            vec![v1.cross(&v2)]
        } else {
            Self::unsupported_residual()
        }
    }

    /// Evaluate G1 continuity (tangent continuity)
    /// G1 (tangent-direction) continuity residual — SKETCH-DCM #45
    /// Slice 7.
    ///
    /// One row: the cross product of the two UNIT traversal tangents
    /// at the join. Direction continuity only — magnitudes are
    /// parameterisation artifacts and must not enter (the old
    /// `(|t1|−|t2|)·0.1` row demanded equal segment lengths, a C1-ish
    /// hack that reported phantom violations). Unsupported pairings /
    /// arities refuse irreducibly, never a silent zero.
    ///
    /// Note the cross-product residual is sign-agnostic between a
    /// smooth join and a cusp (anti-parallel tangents): both zero it.
    /// The solve stays in the basin of the initial placement; the
    /// certificate's measured tangent deviation (in [0, π]) is what
    /// distinguishes them for the caller.
    fn evaluate_g1_continuity(&self, entities: &[EntityRef]) -> Vec<f64> {
        match self.continuity_pair(entities) {
            Some((f1, f2)) => vec![f1.tangent.cross(&f2.tangent)],
            None => Self::unsupported_residual(),
        }
    }

    /// G2 (curvature) continuity residual — SKETCH-DCM #45 Slice 7.
    ///
    /// Two rows: the G1 tangency cross product PLUS the
    /// TRAVERSAL-SIGNED curvature mismatch κ₁ − κ₂ at the join.
    /// Signed curvature is `(x'y'' − y'x'') / |r'|³` oriented along
    /// the walk through the join (reversing a curve's traversal
    /// flips both its tangent and its κ sign) — an unsigned |κ|
    /// comparison cannot distinguish an S-join's inflection (κ jump
    /// of 2/r) from a genuine G2 join, which is exactly the lie the
    /// Slice-7 gate pins away. Higher-order continuity (G3+) is out
    /// of scope for the 2D solver. Refusals emit 2 refuse rows.
    fn evaluate_g2_continuity(&self, entities: &[EntityRef]) -> Vec<f64> {
        match self.continuity_pair(entities) {
            Some((f1, f2)) => vec![f1.tangent.cross(&f2.tangent), f1.curvature - f2.curvature],
            None => vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2],
        }
    }

    /// Stationary-curvature residual (`CurvatureExtremum`,
    /// SKETCH-DCM #45 Slice 7): ∂κ/∂u evaluated at the constrained
    /// point's foot on the spline — zero exactly where the curvature
    /// field is stationary (a local min/max, the biomimetic "apex"
    /// control). Supported shape is `[spline, point]`; everything
    /// else refuses per-shape with the irreducible residual (and
    /// removes zero DOF — see `degrees_of_freedom_removed`).
    fn evaluate_curvature_extremum(&self, entities: &[EntityRef]) -> Vec<f64> {
        let [curve @ EntityRef::Spline(_), point @ EntityRef::Point(_)] = entities else {
            return Self::unsupported_residual();
        };
        let Some(p) = self.get_point_position(point) else {
            return Self::unsupported_residual();
        };
        let Some(geometry) = self.get_spline2d(curve) else {
            return Self::unsupported_residual();
        };
        let Some((_, u)) = spline_foot(&geometry, &p) else {
            return Self::unsupported_residual();
        };
        match spline_curvature_derivative(&geometry, u) {
            Some(dk_du) => vec![dk_du],
            None => Self::unsupported_residual(),
        }
    }

    /// Curvature at the foot of `point` on `curve`, traversal-signed
    /// under the curve's natural parameterisation (increasing u for
    /// splines, the stored `ccw` orientation for arcs, CCW for full
    /// circles, zero for lines). Returns `(foot, κ)`.
    fn curvature_at_point_foot(
        &self,
        curve: &EntityRef,
        point: &EntityRef,
    ) -> Option<(Point2d, f64)> {
        let p = self.get_point_position(point)?;
        match curve {
            EntityRef::Spline(_) => {
                let geometry = self.get_spline2d(curve)?;
                let (foot, u) = spline_foot(&geometry, &p)?;
                let (_, d1, d2) = geometry.derivatives2(u).ok()?;
                Some((foot, signed_curvature_2d(d1, d2)?))
            }
            EntityRef::Arc(_) | EntityRef::Circle(_) => {
                let center = self.get_circle_center(curve)?;
                let radius = self.get_circle_radius(curve)?;
                if radius <= STRICT_TOLERANCE.distance() {
                    return None;
                }
                let v = Vector2d::from_points(&center, &p);
                let len = v.magnitude();
                let foot = if len < STRICT_TOLERANCE.distance() {
                    Point2d::new(center.x + radius, center.y)
                } else {
                    Point2d::new(center.x + v.x / len * radius, center.y + v.y / len * radius)
                };
                let ccw = match curve {
                    EntityRef::Arc(_) => self.arc_ccw_of(curve),
                    _ => true, // full circle: CCW convention, documented
                };
                Some((foot, if ccw { 1.0 / radius } else { -1.0 / radius }))
            }
            EntityRef::Line(_) => {
                let start = self.get_line_start(curve)?;
                let dir = self.get_line_direction(curve)?;
                let d_hat = dir.normalize().ok()?;
                let t = Vector2d::from_points(&start, &p).dot(&d_hat);
                Some((
                    Point2d::new(start.x + t * d_hat.x, start.y + t * d_hat.y),
                    0.0,
                ))
            }
            _ => None,
        }
    }

    /// The traversal-orientation bit of an arc entity (see
    /// [`EntityState::arc_ccw`]); defaults to CCW when the entity is
    /// missing (residuals will already be degrading).
    fn arc_ccw_of(&self, entity: &EntityRef) -> bool {
        self.entity_state
            .get(entity)
            .map(|s| s.arc_ccw)
            .unwrap_or(true)
    }

    /// Reconstruct the full `Spline2d` (rational or not) of a spline
    /// entity from live solver state.
    fn get_spline2d(&self, entity: &EntityRef) -> Option<Spline2d> {
        if self.is_spline_rational(entity) {
            self.get_nurbs_curve2d(entity).map(Spline2d::Nurbs)
        } else {
            self.get_bspline2d(entity).map(Spline2d::BSpline)
        }
    }

    /// Resolve the join frames of a continuity constraint's curve pair
    /// (SKETCH-DCM #45 Slice 7).
    ///
    /// Arities: `[c1, c2]` (join = nearest endpoint pair) or
    /// `[c1, c2, connection_point]` (join = the point's position —
    /// the `add_smooth_tangent_constraint` shape). Frame 1 is the
    /// walk INTO the join along c1, frame 2 the walk OUT along c2.
    /// Full circles have no endpoints, so their traversal is oriented
    /// to align with the partner's tangent (deterministic; two
    /// endpoint-less curves with no connection point refuse).
    fn continuity_pair(&self, entities: &[EntityRef]) -> Option<(CurveJoinFrame, CurveJoinFrame)> {
        let (c1, c2, join) = match entities {
            [c1, c2] => {
                let join = self.nearest_join(c1, c2)?;
                (c1, c2, join)
            }
            [c1, c2, p @ EntityRef::Point(_)] => (c1, c2, self.get_point_position(p)?),
            _ => return None,
        };
        let c1_circle = matches!(c1, EntityRef::Circle(_));
        let c2_circle = matches!(c2, EntityRef::Circle(_));
        if c1_circle {
            let f2 = self.curve_join_frame(c2, join, false, None)?;
            let f1 = self.curve_join_frame(c1, join, true, Some(f2.tangent))?;
            Some((f1, f2))
        } else if c2_circle {
            let f1 = self.curve_join_frame(c1, join, true, None)?;
            let f2 = self.curve_join_frame(c2, join, false, Some(f1.tangent))?;
            Some((f1, f2))
        } else {
            let f1 = self.curve_join_frame(c1, join, true, None)?;
            let f2 = self.curve_join_frame(c2, join, false, None)?;
            Some((f1, f2))
        }
    }

    /// Nearest-endpoint join of two bounded curves: the midpoint of
    /// the closest endpoint pair. When exactly one curve is
    /// endpoint-less (full circle), the bounded curve's endpoint
    /// closest to the circle is the join. `None` when neither curve
    /// has endpoints (ambiguous — pass a connection point).
    fn nearest_join(&self, c1: &EntityRef, c2: &EntityRef) -> Option<Point2d> {
        let e1 = self.curve_endpoints(c1);
        let e2 = self.curve_endpoints(c2);
        match (e1, e2) {
            (Some((a0, a1)), Some((b0, b1))) => {
                let mut best = (a0, b0);
                let mut best_d = f64::INFINITY;
                for a in [a0, a1] {
                    for b in [b0, b1] {
                        let d = (a.x - b.x).powi(2) + (a.y - b.y).powi(2);
                        if d < best_d {
                            best_d = d;
                            best = (a, b);
                        }
                    }
                }
                Some(best.0.midpoint(&best.1))
            }
            (Some((a0, a1)), None) => {
                let center = self.get_circle_center(c2)?;
                let radius = self.get_circle_radius(c2)?;
                let gap =
                    |p: &Point2d| (Vector2d::from_points(&center, p).magnitude() - radius).abs();
                Some(if gap(&a0) <= gap(&a1) { a0 } else { a1 })
            }
            (None, Some((b0, b1))) => {
                let center = self.get_circle_center(c1)?;
                let radius = self.get_circle_radius(c1)?;
                let gap =
                    |p: &Point2d| (Vector2d::from_points(&center, p).magnitude() - radius).abs();
                Some(if gap(&b0) <= gap(&b1) { b0 } else { b1 })
            }
            (None, None) => None,
        }
    }

    /// Endpoints of a bounded curve, in natural-traversal order
    /// (line start→end, arc start-angle→end-angle, spline u_min→u_max).
    /// `None` for endpoint-less kinds (full circles) and unsupported
    /// kinds.
    fn curve_endpoints(&self, entity: &EntityRef) -> Option<(Point2d, Point2d)> {
        match entity {
            EntityRef::Line(_) => Some((self.get_line_start(entity)?, self.get_line_end(entity)?)),
            EntityRef::Arc(_) => {
                let center = self.get_circle_center(entity)?;
                let radius = self.get_circle_radius(entity)?;
                let (a0, a1) = self.get_arc_angles(entity)?;
                Some((
                    Point2d::new(center.x + radius * a0.cos(), center.y + radius * a0.sin()),
                    Point2d::new(center.x + radius * a1.cos(), center.y + radius * a1.sin()),
                ))
            }
            EntityRef::Spline(_) => {
                let geometry = self.get_spline2d(entity)?;
                let (u0, u1) = geometry.parameter_range();
                Some((geometry.evaluate(u0).ok()?, geometry.evaluate(u1).ok()?))
            }
            _ => None,
        }
    }

    /// Unit traversal tangent + traversal-signed curvature of `entity`
    /// where it meets `join` (SKETCH-DCM #45 Slice 7).
    ///
    /// `incoming == true` = the walk runs INTO the join along this
    /// curve; `false` = it leaves the join. The curve's natural
    /// traversal (see [`Self::curve_endpoints`]) is REVERSED when the
    /// join sits at the wrong end for that role, which flips both the
    /// tangent and the signed curvature (planar κ changes sign under
    /// parameter reversal). `align_hint` orients endpoint-less full
    /// circles: their traversal is chosen so the tangent aligns with
    /// the hint (`None` = natural CCW).
    fn curve_join_frame(
        &self,
        entity: &EntityRef,
        join: Point2d,
        incoming: bool,
        align_hint: Option<Vector2d>,
    ) -> Option<CurveJoinFrame> {
        let frame = match entity {
            EntityRef::Line(_) => {
                let (start, end) = self.curve_endpoints(entity)?;
                let tangent = Vector2d::from_points(&start, &end).normalize().ok()?;
                let at_start = distance_sq(&start, &join) <= distance_sq(&end, &join);
                let reversed = if incoming { at_start } else { !at_start };
                CurveJoinFrame {
                    tangent: if reversed {
                        tangent.scale(-1.0)
                    } else {
                        tangent
                    },
                    curvature: 0.0,
                    join,
                }
            }
            EntityRef::Arc(_) => {
                let center = self.get_circle_center(entity)?;
                let radius = self.get_circle_radius(entity)?;
                if radius <= STRICT_TOLERANCE.distance() {
                    return None;
                }
                let (a0, a1) = self.get_arc_angles(entity)?;
                let ccw = self.arc_ccw_of(entity);
                let p0 = Point2d::new(center.x + radius * a0.cos(), center.y + radius * a0.sin());
                let p1 = Point2d::new(center.x + radius * a1.cos(), center.y + radius * a1.sin());
                let at_start = distance_sq(&p0, &join) <= distance_sq(&p1, &join);
                let theta = if at_start { a0 } else { a1 };
                // Natural traversal start→end sweeps CCW when the
                // stored orientation bit says so; tangent and signed
                // curvature follow that traversal.
                let (tangent, curvature) = if ccw {
                    (Vector2d::new(-theta.sin(), theta.cos()), 1.0 / radius)
                } else {
                    (Vector2d::new(theta.sin(), -theta.cos()), -1.0 / radius)
                };
                let reversed = if incoming { at_start } else { !at_start };
                CurveJoinFrame {
                    tangent: if reversed {
                        tangent.scale(-1.0)
                    } else {
                        tangent
                    },
                    curvature: if reversed { -curvature } else { curvature },
                    join,
                }
            }
            EntityRef::Circle(_) => {
                let center = self.get_circle_center(entity)?;
                let radius = self.get_circle_radius(entity)?;
                if radius <= STRICT_TOLERANCE.distance() {
                    return None;
                }
                let v = Vector2d::from_points(&center, &join);
                if v.magnitude() < STRICT_TOLERANCE.distance() {
                    return None;
                }
                let theta = v.y.atan2(v.x);
                let mut tangent = Vector2d::new(-theta.sin(), theta.cos());
                let mut curvature = 1.0 / radius;
                if let Some(hint) = align_hint {
                    if tangent.dot(&hint) < 0.0 {
                        tangent = tangent.scale(-1.0);
                        curvature = -curvature;
                    }
                }
                CurveJoinFrame {
                    tangent,
                    curvature,
                    join,
                }
            }
            EntityRef::Spline(_) => {
                let geometry = self.get_spline2d(entity)?;
                let (u0, u1) = geometry.parameter_range();
                let start = geometry.evaluate(u0).ok()?;
                let end = geometry.evaluate(u1).ok()?;
                let at_start = distance_sq(&start, &join) <= distance_sq(&end, &join);
                let u = if at_start { u0 } else { u1 };
                let (_, d1, d2) = geometry.derivatives2(u).ok()?;
                let tangent = d1.normalize().ok()?;
                let curvature = signed_curvature_2d(d1, d2)?;
                let reversed = if incoming { at_start } else { !at_start };
                CurveJoinFrame {
                    tangent: if reversed {
                        tangent.scale(-1.0)
                    } else {
                        tangent
                    },
                    curvature: if reversed { -curvature } else { curvature },
                    join,
                }
            }
            _ => return None,
        };
        Some(frame)
    }

    /// Measure the continuity deviation a constraint certifies, from
    /// LIVE solver state (SKETCH-DCM #45 Slice 7 — feeds the
    /// certificate's [`super::sketch_certificate::ContinuityFact`]s).
    /// `None` = the pairing is unsupported (the residual refuses) —
    /// the certificate then flags the fact unmeasured rather than
    /// fabricating numbers.
    pub(crate) fn measure_continuity(
        &self,
        constraint: &Constraint,
    ) -> Option<ContinuityMeasurement> {
        match &constraint.constraint_type {
            ConstraintType::Geometric(GeometricConstraint::SmoothTangent) => {
                let (f1, f2) = self.continuity_pair(&constraint.entities)?;
                Some(ContinuityMeasurement {
                    join: f1.join,
                    tangent_deviation_rad: Some(tangent_angle_between(f1.tangent, f2.tangent)),
                    curvature_deviation: None,
                })
            }
            ConstraintType::Geometric(GeometricConstraint::CurvatureContinuity) => {
                let (f1, f2) = self.continuity_pair(&constraint.entities)?;
                Some(ContinuityMeasurement {
                    join: f1.join,
                    tangent_deviation_rad: Some(tangent_angle_between(f1.tangent, f2.tangent)),
                    curvature_deviation: Some((f1.curvature - f2.curvature).abs()),
                })
            }
            ConstraintType::Geometric(GeometricConstraint::CurvatureExtremum) => {
                let [curve @ EntityRef::Spline(_), point @ EntityRef::Point(_)] =
                    constraint.entities.as_slice()
                else {
                    return None;
                };
                let p = self.get_point_position(point)?;
                let geometry = self.get_spline2d(curve)?;
                let (foot, u) = spline_foot(&geometry, &p)?;
                Some(ContinuityMeasurement {
                    join: foot,
                    tangent_deviation_rad: None,
                    curvature_deviation: Some(spline_curvature_derivative(&geometry, u)?.abs()),
                })
            }
            ConstraintType::Dimensional(DimensionalConstraint::Curvature(target)) => {
                let [curve, point @ EntityRef::Point(_)] = constraint.entities.as_slice() else {
                    return None;
                };
                let (foot, k) = self.curvature_at_point_foot(curve, point)?;
                Some(ContinuityMeasurement {
                    join: foot,
                    tangent_deviation_rad: None,
                    curvature_deviation: Some((k - target).abs()),
                })
            }
            _ => None,
        }
    }

    // Helper methods for entity queries
    fn is_line(&self, entity: &EntityRef) -> bool {
        matches!(entity, EntityRef::Line(_))
    }

    fn is_circle(&self, entity: &EntityRef) -> bool {
        matches!(entity, EntityRef::Circle(_) | EntityRef::Arc(_))
    }

    fn get_line_point(&self, entity: &EntityRef) -> Option<Point2d> {
        if let EntityRef::Line(_id) = entity {
            if let Some((start, _end)) = self.derived_segment_of(entity) {
                return self.get_point_position(&start);
            }
            self.entity_state.get(entity).and_then(|state| {
                if state.parameters.len() >= 2 {
                    Some(Point2d::new(state.parameters[0], state.parameters[1]))
                } else {
                    None
                }
            })
        } else {
            None
        }
    }

    fn get_line_start(&self, entity: &EntityRef) -> Option<Point2d> {
        // Lines in this solver are parameterized as (point, direction); the
        // anchored point is the start.
        self.get_line_point(entity)
    }

    fn get_line_end(&self, entity: &EntityRef) -> Option<Point2d> {
        if let Some((_start, end)) = self.derived_segment_of(entity) {
            return self.get_point_position(&end);
        }
        // Legacy (point, direction) parameterisation has no length —
        // fabricate one. Real segments take the derived path above.
        if let (Some(start), Some(dir)) =
            (self.get_line_point(entity), self.get_line_direction(entity))
        {
            let scaled_dir = dir.scale(100.0);
            Some(Point2d::new(start.x + scaled_dir.x, start.y + scaled_dir.y))
        } else {
            None
        }
    }

    /// Length of a line — `None` for every non-LINE kind AND for a
    /// legacy (point, direction) line.
    ///
    /// Without the kind guard the old fallback handed a circle, a
    /// spline or a point the fabricated length 100.0, which `Equal`
    /// and `Length` then compared against a real target. The legacy
    /// arm was the same fabrication one step further in: a
    /// (point, direction) line is an UNBOUNDED carrier and has no
    /// length, so `Some(100.0)` reported a measurement of a thing that
    /// does not exist — and `Length(l) = 100` would have read as
    /// satisfied. Only a shared-endpoint segment has a length; every
    /// production line is one (`Sketch::add_line` takes two points).
    fn get_line_length(&self, entity: &EntityRef) -> Option<f64> {
        if !matches!(entity, EntityRef::Line(_)) {
            return None;
        }
        let (start, end) = self.derived_segment_of(entity)?;
        let a = self.get_point_position(&start)?;
        let b = self.get_point_position(&end)?;
        Some(a.distance_to(&b))
    }

    /// Read the angular range stored on an arc's entity state.
    ///
    /// Arc parameter layout matches the constructor in `EntityState::arc`:
    /// `[center.x, center.y, radius, start_angle, end_angle]`. Returns
    /// `None` if the entity is not an arc or its state is malformed.
    fn get_arc_angles(&self, entity: &EntityRef) -> Option<(f64, f64)> {
        match entity {
            EntityRef::Arc(_) => {
                // Shared-variable dispatch (SKETCH-DCM #45 Slice 1):
                // endpoint-derived arcs compute angles from the shared
                // points; shared-center arcs store them at
                // `parameters[1..3]` (`[r, a0, a1]` layout).
                if self.derived_arc_endpoints_of(entity).is_some() {
                    return self
                        .derived_arc_geometry(entity)
                        .map(|(_, _, a0, a1)| (a0, a1));
                }
                if self.derived_center_of(entity).is_some() {
                    return self.entity_state.get(entity).and_then(|state| {
                        if state.parameters.len() >= 3 {
                            Some((state.parameters[1], state.parameters[2]))
                        } else {
                            None
                        }
                    });
                }
                self.entity_state.get(entity).and_then(|state| {
                    if state.parameters.len() >= 5 {
                        Some((state.parameters[3], state.parameters[4]))
                    } else {
                        None
                    }
                })
            }
            _ => None,
        }
    }
}

/// Tangent + traversal-signed curvature of a curve where it meets a
/// join (SKETCH-DCM #45 Slice 7). Produced by
/// [`ConstraintSolver::curve_join_frame`]; consumed by the G1/G2
/// evaluators and [`ConstraintSolver::measure_continuity`].
struct CurveJoinFrame {
    /// Unit tangent oriented ALONG the walk through the join.
    tangent: Vector2d,
    /// Signed curvature under that same traversal
    /// (κ = (x'y'' − y'x'') / |r'|³ — de Boor / Farin planar form).
    curvature: f64,
    /// The join location the frame was evaluated at.
    join: Point2d,
}

/// One measured continuity deviation, feeding the certificate's
/// `ContinuityFact` (SKETCH-DCM #45 Slice 7).
pub(crate) struct ContinuityMeasurement {
    /// Join / foot location in sketch coordinates.
    pub join: Point2d,
    /// Angle between the traversal tangents, radians in `[0, π]`.
    pub tangent_deviation_rad: Option<f64>,
    /// Curvature deviation (|κ₁ − κ₂|, |κ − target|, or |∂κ/∂u|).
    pub curvature_deviation: Option<f64>,
}

/// Squared distance between two points (join-end classification).
fn distance_sq(a: &Point2d, b: &Point2d) -> f64 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2)
}

/// High-precision closest-point foot of `p` on a spline: the curve's
/// own `closest_point` (coarse scan + damped refinement) SEEDS a full
/// Newton iteration on the stationarity condition
/// `f(u) = (C(u) − P) · C'(u) = 0` with the exact derivative
/// `f'(u) = |C'|² + (C − P) · C''` (Piegl & Tiller §6.1, point
/// projection). Curvature-class residuals need this: unlike the
/// perpendicular-distance residual (variational — first-order
/// INSENSITIVE to foot error), κ at the foot is first-order sensitive,
/// so a ~1e-3-loose foot would turn the solver's 1e-8
/// finite-difference Jacobian into noise.
///
/// G7 — the loop above exits on EITHER a converged step (`done`) or a
/// vanishing derivative (`fp.abs() < 1e-18`) or simply running out of
/// iterations, and previously returned `Some` identically in all three
/// cases: a non-converged `u` fed downstream curvature residuals
/// (`spline_curvature_derivative`) and certificate `ContinuityFact`s
/// as if it were exact. This tail re-evaluates the stationarity
/// residual `f(u) = (C(u) − P) · C'(u)` at the FINAL `u` (not the
/// stale `f` from the iteration that produced it) and refuses
/// (`None`) when it exceeds a scale-aware bound — every caller already
/// handles `None` honestly (`unsupported_residual` in the
/// G1/G2/CurvatureExtremum evaluators).
///
/// The check applies ONLY when `u` lands strictly inside `(u0, u1)`.
/// At a clamped parameter-range endpoint the true constrained optimum
/// legitimately has a large, nonzero `f` (the unconstrained Newton
/// step points outside the curve's domain and gets clamped back) —
/// that is the CORRECT answer for a foot pinned to a curve end, not a
/// convergence failure, and gating on interior-only avoids turning
/// every such endpoint foot into a false refusal (pinned empirically:
/// `red_g1_with_spline_is_never_a_silent_zero`-style fixtures produce
/// exactly this boundary shape).
///
/// Bound: `STRICT_TOLERANCE.distance() * max(|C'(u)|², 1) *
/// max(|C(u) − P|, 1)`. `f` is a dot product of a vector with
/// magnitude `|C(u) − P|` against one with magnitude `|C'(u)|`, so its
/// achievable floating-point/algorithmic noise floor scales with that
/// product — matching the file's existing scale-aware pattern (e.g.
/// `ConstraintDiagnosis`'s rank test: `norm > STRICT_TOLERANCE.distance()
/// * row_norm.max(1.0)`). Calibrated empirically against every
/// existing interior `spline_foot` consumer fixture (SKETCH-DCM #45
/// Slice 7 continuity/extremum suites): converged residuals there sit
/// at `|f| ≈ 1e-13..1e-17` against bounds of `≈ 1e-7..1e-5` for the
/// observed `|C'|²` (≈2..950) and `|C(u)−P|` (≈1e-16..6) ranges — a
/// ≥10⁶× margin, so no currently-passing consumer is pushed into a
/// refuse row by this gate.
fn spline_foot(geometry: &Spline2d, p: &Point2d) -> Option<(Point2d, f64)> {
    let (u0, u1) = geometry.parameter_range();
    let (_, seed) = geometry.closest_point(p, &Tolerance2d::default()).ok()?;
    let mut u = seed.clamp(u0, u1);
    for _ in 0..30 {
        let (c, d1, d2) = geometry.derivatives2(u).ok()?;
        let rx = c.x - p.x;
        let ry = c.y - p.y;
        let f = rx * d1.x + ry * d1.y;
        let fp = d1.x * d1.x + d1.y * d1.y + rx * d2.x + ry * d2.y;
        if fp.abs() < 1e-18 {
            break;
        }
        let step = f / fp;
        let next = (u - step).clamp(u0, u1);
        let done = (next - u).abs() < 1e-14;
        u = next;
        if done {
            break;
        }
    }
    let (c, d1, _) = geometry.derivatives2(u).ok()?;
    let rx = c.x - p.x;
    let ry = c.y - p.y;
    let range = u1 - u0;
    let interior = range > 0.0 && (u - u0) > range * 1e-9 && (u1 - u) > range * 1e-9;
    if interior {
        let f = rx * d1.x + ry * d1.y;
        let speed_sq = d1.x * d1.x + d1.y * d1.y;
        let r_mag = (rx * rx + ry * ry).sqrt();
        let bound = STRICT_TOLERANCE.distance() * speed_sq.max(1.0) * r_mag.max(1.0);
        if f.abs() > bound {
            return None;
        }
    }
    Some((geometry.evaluate(u).ok()?, u))
}

/// Planar signed curvature from first/second parameter derivatives:
/// κ = (x'y'' − y'x'') / |r'|³ (Farin, *Curves and Surfaces for CAGD*
/// §11; sign = left-turning positive along increasing parameter).
/// `None` when the first derivative degenerates (κ undefined).
fn signed_curvature_2d(d1: Vector2d, d2: Vector2d) -> Option<f64> {
    let speed_sq = d1.x * d1.x + d1.y * d1.y;
    if speed_sq < 1e-18 {
        return None;
    }
    Some((d1.x * d2.y - d1.y * d2.x) / speed_sq.powf(1.5))
}

/// ∂κ/∂u of a spline at `u` by central differences over the exact
/// derivative evaluations (h = 1e-4 of the parameter range, clamped
/// inside it). The differencing is over κ(u) — itself computed from
/// EXACT de Boor derivatives — so the only approximation is the
/// third-derivative term, consistent with the solver's own
/// finite-difference Jacobian.
fn spline_curvature_derivative(geometry: &Spline2d, u: f64) -> Option<f64> {
    let (u0, u1) = geometry.parameter_range();
    let h = (u1 - u0) * 1e-4;
    if !(h > 0.0) {
        return None;
    }
    let uc = u.clamp(u0 + h, u1 - h);
    let kappa = |uu: f64| -> Option<f64> {
        let (_, d1, d2) = geometry.derivatives2(uu).ok()?;
        signed_curvature_2d(d1, d2)
    };
    Some((kappa(uc + h)? - kappa(uc - h)?) / (2.0 * h))
}

/// Angle between two unit tangents, radians in `[0, π]` — the
/// certificate's measured G1 deviation (0 = smooth, π = cusp).
fn tangent_angle_between(a: Vector2d, b: Vector2d) -> f64 {
    a.cross(&b).abs().atan2(a.dot(&b))
}

/// Map a `ConstraintPriority` to a numerical weight applied to its
/// row(s) in the Jacobian and corresponding residual entries.
///
/// The ratios are chosen so the weighted least-squares objective
/// respects the documented semantics:
/// - `Required` and `High` carry full weight — they are the
///   sketch's actual rigid constraints and must be solved exactly
///   when feasible.
/// - `Medium` and `Low` are best-effort. They participate in the
///   Newton step but are dominated when they conflict with a
///   higher-priority constraint. This is how a "soft" drag target
///   stays subordinate to the persistent constraints already on the
///   sketch — pulling the dragged point toward the cursor only as
///   far as the rigid constraint manifold allows.
fn priority_weight(p: ConstraintPriority) -> f64 {
    match p {
        ConstraintPriority::Required => 1.0,
        ConstraintPriority::High => 1.0,
        ConstraintPriority::Medium => 1e-2,
        ConstraintPriority::Low => 1e-3,
    }
}

impl EntityState {
    /// Number of free (non-fixed) parameters.
    fn free_param_count(&self) -> usize {
        self.free_params().count()
    }

    /// The `(index, value)` pairs of this state's FREE parameters.
    ///
    /// THE single definition of "which parameters the solver may move".
    /// Three places need that set and every one of them must produce
    /// the SAME set in the SAME order, because the Jacobian's columns,
    /// the Newton delta's entries and the DOF count are all indexed by
    /// position within it: `jacobian_with_columns` allocates one column
    /// per pair, `apply_updates` consumes one delta entry per pair, and
    /// `free_param_count` reports how many there are. Three separate
    /// enumerations of `fixed_mask` agree only as long as nothing about
    /// them drifts; one shared iterator agrees by construction.
    ///
    /// This orders ONE entity's parameters.
    /// [`ConstraintSolver::ordered_free_params`] is the same argument
    /// one level up -- it orders the ENTITIES, and for the same reason:
    /// the column layout must be a function of the sketch, not of the
    /// entity map's hash order over random uuids.
    ///
    /// It zips `parameters` against `fixed_mask` rather than indexing
    /// one by the other's length. A state whose two vectors ever
    /// disagreed would yield only the pairs they agree on -- fewer
    /// parameters than intended, but the SAME fewer everywhere, so the
    /// column layout and the delta layout still describe each other.
    /// Indexing instead is what allowed a length mismatch to drop a
    /// Jacobian column while the delta walk kept counting, skewing
    /// every parameter after it onto its neighbour's update.
    fn free_params(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        self.parameters
            .iter()
            .copied()
            .zip(self.fixed_mask.iter().copied())
            .enumerate()
            .filter(|(_, (_, fixed))| !*fixed)
            .map(|(index, (value, _))| (index, value))
    }

    /// Clone with every parameter frozen — placed geometry inside a
    /// DR-plan step solver (SKETCH-DCM #45 Slice 3): the step can read
    /// it through the residual accessors but Newton sees zero columns
    /// from it.
    fn frozen(&self) -> Self {
        let mut clone = self.clone();
        clone.fixed_mask = vec![true; clone.fixed_mask.len()];
        clone
    }

    /// Entities this state structurally shares variables with
    /// (the Slice-1 shared-variable model): a derived segment's or
    /// endpoint-derived arc's endpoints, a shared center's point.
    fn derived_refs(&self) -> Vec<EntityRef> {
        let mut refs = Vec::new();
        if let Some((start, end)) = self.derived_segment {
            refs.push(start);
            refs.push(end);
        }
        if let Some((start, end)) = self.derived_arc_endpoints {
            refs.push(start);
            refs.push(end);
        }
        if let Some(center) = self.derived_center {
            refs.push(center);
        }
        if let Some(cps) = &self.derived_spline_cps {
            refs.extend(cps.iter().copied());
        }
        refs
    }

    /// Stamp the arc traversal-orientation bit (see
    /// [`EntityState::arc_ccw`]). Builder-style so `populate_solver`
    /// can chain it onto any arc constructor without widening their
    /// signatures.
    pub fn with_arc_ccw(mut self, ccw: bool) -> Self {
        self.arc_ccw = ccw;
        self
    }

    /// Create state for a spline whose control points are SHARED point
    /// entities (shared-variable model, SKETCH-DCM #45 Slice 7).
    ///
    /// Zero private parameters: geometry is a pure function of the
    /// referenced points' live state plus the pinned structural
    /// metadata (degree, knots, optional rational weights). The DOF
    /// contract mirrors derived segments — an n-CP shared spline
    /// contributes 0 DOF; its control points contribute 2 each, once,
    /// as points.
    pub fn spline_shared(
        degree: usize,
        knots: Vec<f64>,
        weights: Option<Vec<f64>>,
        control_points: Vec<EntityRef>,
    ) -> Self {
        Self {
            parameters: Vec::new(),
            fixed_mask: Vec::new(),
            spline: Some(SplineMetadata {
                degree,
                knots,
                weights,
            }),
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: Some(control_points),
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a point
    pub fn point(pos: Point2d, fixed: bool) -> Self {
        Self {
            parameters: vec![pos.x, pos.y],
            fixed_mask: vec![fixed, fixed],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a line
    pub fn line(point: Point2d, direction: Vector2d, point_fixed: bool, dir_fixed: bool) -> Self {
        Self {
            parameters: vec![point.x, point.y, direction.x, direction.y],
            fixed_mask: vec![point_fixed, point_fixed, dir_fixed, dir_fixed],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a segment line DERIVED from two point
    /// entities (shared-variable model). Contributes ZERO degrees of
    /// freedom: its geometry is a pure function of the endpoint
    /// points' parameters.
    pub fn segment_between(start: EntityRef, end: EntityRef) -> Self {
        Self {
            parameters: Vec::new(),
            fixed_mask: Vec::new(),
            spline: None,
            polyline: None,
            derived_segment: Some((start, end)),
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for an arc DERIVED from two shared endpoint point
    /// entities (shared-variable model, SKETCH-DCM #45 Slice 1).
    ///
    /// # Parameterization: chord-frame center offset
    ///
    /// The single private parameter is `t = (C − M) · p̂`, the SIGNED
    /// offset of the arc's center `C` from the chord midpoint
    /// `M = (S + E) / 2` along the chord's left-hand unit
    /// perpendicular `p̂ = rot90((E − S) / ‖E − S‖)`. Everything else
    /// derives:
    ///
    /// ```text
    ///     C  = M + t·p̂
    ///     r  = √(t² + (‖E − S‖ / 2)²)
    ///     θ₀ = atan2(S − C),  θ₁ = atan2(E − C)
    /// ```
    ///
    /// Why this variant and not the alternatives named in the Slice-1
    /// spec:
    ///
    /// - **(center point, r) with derived endpoint angles** would keep
    ///   the arc's center/radius as private (or shared-point) state
    ///   and require the solver to hold `‖S − C‖ = r = ‖E − C‖` as two
    ///   IMPLICIT residuals. That is residual-mediated internal
    ///   consistency — the exact failure mode this slice exists to
    ///   remove — and it forces implicit-constraint bookkeeping into
    ///   every DOF count. Refused.
    /// - **(r, bulge)** (bulge = tan(sweep/4)) is also 1-DOF but blows
    ///   up as the sweep approaches a full turn and degenerates
    ///   non-smoothly near zero sweep. The chord offset `t` is smooth
    ///   and total: every center position on the perpendicular
    ///   bisector — every radius ≥ half-chord, minor and major arcs,
    ///   both bulge sides — is exactly one finite `t`. Its only
    ///   singularity is `S = E` (no chord), which is a degenerate arc
    ///   the creation API already rejects; if solving drives the
    ///   points transiently coincident the accessors return `None`
    ///   and the affected residuals degrade to zero for that
    ///   iteration instead of emitting NaN.
    ///
    /// Structural consequence (the point of the slice): the arc
    /// contributes exactly 1 DOF; its endpoint coordinates are counted
    /// once, in the shared points; DOF arithmetic is pure counting
    /// with zero implicit constraints — decomposition-ready.
    ///
    /// The `ccw` orientation bit is NOT solver state (discrete, not
    /// differentiable) — the sketch bridge preserves it across solve
    /// cycles exactly as for legacy arcs.
    pub fn arc_between(start: EntityRef, end: EntityRef, center_offset: f64) -> Self {
        Self {
            parameters: vec![center_offset],
            fixed_mask: vec![false],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: Some((start, end)),
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for an arc whose CENTER is a shared point entity
    /// (shared-variable model, SKETCH-DCM #45 Slice 1).
    ///
    /// Parameter layout is `[radius, start_angle, end_angle]` — the
    /// center's coordinates live in the referenced point entity and
    /// are read through [`ConstraintSolver::get_circle_center`]'s
    /// derived dispatch. 3 private DOF + 2 in the point = the arc's
    /// full 5, counted once.
    pub fn arc_centered(center: EntityRef, radius: f64, start_angle: f64, end_angle: f64) -> Self {
        Self {
            parameters: vec![radius, start_angle, end_angle],
            fixed_mask: vec![false, false, false],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: Some(center),
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a circle whose CENTER is a shared point entity
    /// (shared-variable model, SKETCH-DCM #45 Slice 1).
    ///
    /// Parameter layout is `[radius]` — the center's coordinates live
    /// in the referenced point entity, once, so circles referencing
    /// the same point are concentric by construction.
    pub fn circle_centered(center: EntityRef, radius: f64) -> Self {
        Self {
            parameters: vec![radius],
            fixed_mask: vec![false],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: Some(center),
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a circle
    pub fn circle(center: Point2d, radius: f64, center_fixed: bool, radius_fixed: bool) -> Self {
        Self {
            parameters: vec![center.x, center.y, radius],
            fixed_mask: vec![center_fixed, center_fixed, radius_fixed],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for an arc.
    ///
    /// Parameter layout is `[center.x, center.y, radius, start_angle,
    /// end_angle]` — matches the comment on `get_arc_angles` and the
    /// `EntityUpdate::Arc(center, radius, start_angle, end_angle)`
    /// emission path. `ccw` is not stored as a solver parameter
    /// (orientation is a discrete bit, not a continuously-varying
    /// quantity the solver could differentiate over); the sketch
    /// bridge preserves it across solve cycles.
    ///
    /// The three fix flags follow the same shape as `circle(…)`:
    /// `center_fixed` pins both x and y; `radius_fixed` pins the
    /// scalar; `angles_fixed` pins both angular endpoints together.
    /// Splitting start/end fix into separate flags would be a no-op
    /// for every constraint that currently exists (tangent / equal /
    /// radius / concentric / point-on-curve all leave the angles
    /// free), so the simpler API ships first; refine if a user
    /// surface needs per-endpoint pinning later.
    pub fn arc(
        center: Point2d,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        center_fixed: bool,
        radius_fixed: bool,
        angles_fixed: bool,
    ) -> Self {
        Self {
            parameters: vec![center.x, center.y, radius, start_angle, end_angle],
            fixed_mask: vec![
                center_fixed,
                center_fixed,
                radius_fixed,
                angles_fixed,
                angles_fixed,
            ],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a rectangle.
    ///
    /// Parameter layout is `[center.x, center.y, width, height,
    /// rotation]` — matches `EntityUpdate::Rectangle(center, width,
    /// height, rotation)` and the emission path in
    /// `get_entity_updates`. Because the layout puts the center at
    /// `params[0..=1]`, `get_point_position` already returns the
    /// rectangle's center, which means `Coincident`, `Distance`,
    /// `XCoordinate`, and `YCoordinate` constraints work for
    /// rectangles without any further dispatch.
    ///
    /// Four fix flags:
    /// - `center_fixed` pins both x and y of the center together.
    /// - `width_fixed` / `height_fixed` pin the scalar dimensions
    ///   independently — a rectangle with width fixed can still flex
    ///   in height, which is what the snap engine wants when an
    ///   Equal constraint propagates only one dimension.
    /// - `rotation_fixed` pins the rotation angle.
    pub fn rectangle(
        center: Point2d,
        width: f64,
        height: f64,
        rotation: f64,
        center_fixed: bool,
        width_fixed: bool,
        height_fixed: bool,
        rotation_fixed: bool,
    ) -> Self {
        Self {
            parameters: vec![center.x, center.y, width, height, rotation],
            fixed_mask: vec![
                center_fixed,
                center_fixed,
                width_fixed,
                height_fixed,
                rotation_fixed,
            ],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for an ellipse.
    ///
    /// Parameter layout is `[center.x, center.y, semi_major, semi_minor,
    /// rotation]` — matches `EntityUpdate::Ellipse(center, semi_major,
    /// semi_minor, rotation)` and the emission path in
    /// `get_entity_updates`. The leading two slots are the centre, so
    /// `get_point_position` already returns the ellipse centre and
    /// `Coincident`, `Distance`, `XCoordinate`, and `YCoordinate`
    /// constraints work for ellipses without any further dispatch.
    /// `get_circle_center` also matches `EntityRef::Ellipse`, which
    /// makes `Concentric` work between any pair of {Circle, Arc,
    /// Rectangle, Ellipse}.
    ///
    /// Four fix flags:
    /// - `center_fixed` pins both x and y of the centre together.
    /// - `semi_major_fixed` / `semi_minor_fixed` pin the scalar axis
    ///   lengths independently — an ellipse with `semi_major` fixed
    ///   can still flex in `semi_minor`, which is what the snap
    ///   engine wants when an Equal constraint propagates only one
    ///   dimension.
    /// - `rotation_fixed` pins the rotation angle.
    ///
    /// The `semi_major >= semi_minor` convention enforced by
    /// `Ellipse2d::new` is applied only on write-back (see
    /// `apply_solver_result`); inside the solver `semi_major` and
    /// `semi_minor` are independent free parameters, which keeps the
    /// Jacobian well-conditioned.
    pub fn ellipse(
        center: Point2d,
        semi_major: f64,
        semi_minor: f64,
        rotation: f64,
        center_fixed: bool,
        semi_major_fixed: bool,
        semi_minor_fixed: bool,
        rotation_fixed: bool,
    ) -> Self {
        Self {
            parameters: vec![center.x, center.y, semi_major, semi_minor, rotation],
            fixed_mask: vec![
                center_fixed,
                center_fixed,
                semi_major_fixed,
                semi_minor_fixed,
                rotation_fixed,
            ],
            spline: None,
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a non-rational B-Spline curve.
    ///
    /// Parameter layout is `[cp0.x, cp0.y, cp1.x, cp1.y, …, cpn.x,
    /// cpn.y]` — 2n entries for n control points. The 2D solver treats
    /// each `(x, y)` pair as two independent free parameters, so an
    /// unconstrained B-spline with n control points contributes 2n
    /// DOFs — exactly matching [`ParametricSpline2d::degrees_of_freedom`].
    ///
    /// Knots and degree are pinned across solves (see
    /// [`SplineMetadata`]). The kernel needs them to reconstruct a
    /// [`BSpline2d`] when evaluating `PointOnCurve` residuals; varying
    /// them would be a structural edit (refine / elevate) outside the
    /// constraint-solver contract.
    ///
    /// `fixed_control_points` pins every control point's x and y
    /// together. Per-control-point pinning is a no-op for every
    /// currently-defined constraint (PointOnCurve / Coincident-to-first
    /// don't need it) so the simpler API ships first; refine if a user
    /// surface needs per-CP locking later.
    ///
    /// **NURBS:** rational NURBS curves are deferred to a follow-up
    /// slice. The naive route (project through [`NurbsCurve2d::to_bspline`])
    /// loses the rational-denominator term and changes the curve's
    /// geometry, so it would drive the solver toward the wrong point.
    /// A native rational `closest_point` on `NurbsCurve2d` lands first,
    /// then a sibling `spline_nurbs` constructor wires it into the
    /// solver.
    pub fn spline_bspline(
        degree: usize,
        control_points: Vec<Point2d>,
        knots: Vec<f64>,
        fixed_control_points: bool,
    ) -> Self {
        let mut parameters = Vec::with_capacity(control_points.len() * 2);
        let mut fixed_mask = Vec::with_capacity(control_points.len() * 2);
        for cp in &control_points {
            parameters.push(cp.x);
            parameters.push(cp.y);
            fixed_mask.push(fixed_control_points);
            fixed_mask.push(fixed_control_points);
        }
        Self {
            parameters,
            fixed_mask,
            spline: Some(SplineMetadata {
                degree,
                knots,
                weights: None,
            }),
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a rational NURBS curve.
    ///
    /// Parameter layout matches [`EntityState::spline_bspline`]: a
    /// flat `[cp0.x, cp0.y, cp1.x, cp1.y, …]` pack of 2n entries for
    /// n control points. Weights live in [`SplineMetadata::weights`]
    /// and are pinned (see that field's doc). The solver therefore
    /// reports 2n DOFs for an unconstrained NURBS curve — the same
    /// as a B-Spline of equal control-point count. Per-weight free
    /// solving is a follow-up slice (would need a 3n pack +
    /// non-negativity guard on each Newton step).
    ///
    /// `weights.len()` MUST equal `control_points.len()`. Mismatch is
    /// rejected at curve-reconstruction time in
    /// [`ConstraintSolver::get_nurbs_curve2d`] (returns `None`,
    /// degrading the residual to zero rather than panicking).
    pub fn spline_nurbs(
        degree: usize,
        control_points: Vec<Point2d>,
        weights: Vec<f64>,
        knots: Vec<f64>,
        fixed_control_points: bool,
    ) -> Self {
        let mut parameters = Vec::with_capacity(control_points.len() * 2);
        let mut fixed_mask = Vec::with_capacity(control_points.len() * 2);
        for cp in &control_points {
            parameters.push(cp.x);
            parameters.push(cp.y);
            fixed_mask.push(fixed_control_points);
            fixed_mask.push(fixed_control_points);
        }
        Self {
            parameters,
            fixed_mask,
            spline: Some(SplineMetadata {
                degree,
                knots,
                weights: Some(weights),
            }),
            polyline: None,
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }

    /// Create state for a polyline (piecewise-linear curve).
    ///
    /// Parameter layout is `[v0.x, v0.y, v1.x, v1.y, …, vn.x, vn.y]` —
    /// 2n entries for n vertices. The 2D solver treats each `(x, y)`
    /// pair as two independent free parameters, so an unconstrained
    /// polyline with n vertices contributes 2n DOFs — exactly matching
    /// [`ParametricPolyline2d::degrees_of_freedom`].
    ///
    /// The `is_closed` flag is pinned across solves (see
    /// [`PolylineMetadata`]). The kernel needs it to reconstruct a
    /// [`Polyline2d`] when evaluating `PointOnCurve` residuals;
    /// changing it (open ↔ closed) is a structural edit (adding or
    /// removing the wrap-around segment) outside the constraint-solver
    /// contract.
    ///
    /// `fixed_vertices` pins every vertex's x and y together.
    /// Per-vertex pinning is a no-op for every currently-defined
    /// constraint (PointOnCurve does not need it) so the simpler API
    /// ships first; refine if a user surface needs per-vertex locking
    /// later.
    pub fn polyline(vertices: Vec<Point2d>, is_closed: bool, fixed_vertices: bool) -> Self {
        let mut parameters = Vec::with_capacity(vertices.len() * 2);
        let mut fixed_mask = Vec::with_capacity(vertices.len() * 2);
        for v in &vertices {
            parameters.push(v.x);
            parameters.push(v.y);
            fixed_mask.push(fixed_vertices);
            fixed_mask.push(fixed_vertices);
        }
        Self {
            parameters,
            fixed_mask,
            spline: None,
            polyline: Some(PolylineMetadata { is_closed }),
            derived_segment: None,
            derived_arc_endpoints: None,
            derived_center: None,
            derived_spline_cps: None,
            arc_ccw: true,
            sequence: UNSEQUENCED_ENTITY_STATE,
        }
    }
}

#[cfg(test)]
mod tests {
    //! Coverage tests for the 2D constraint solver.
    //!
    //! These tests exercise:
    //! - Solver lifecycle / configuration (Category A)
    //! - Convergence-status enumeration (Category B)
    //! - Geometric-constraint evaluators (Category C)
    //! - Dimensional-constraint evaluators (Category D)
    //! - Jacobian computation via numerical differentiation (Category E)
    //! - Gaussian elimination (Category F)
    //! - Parameter-update damping and the fixed mask (Category G)
    //! - Violation reporting (Category H)
    //! - Robustness / degenerate inputs (Category I)
    //!
    //! Tests use only the public surface of [`ConstraintSolver`] and
    //! [`EntityState`]; the Polyline entity kind whose state cannot
    //! yet be authored through the public API is exercised indirectly
    //! via constraints it shares with the supported kinds
    //! (Point, Line, Circle, Arc, Rectangle, Ellipse, Spline).
    //! B-Spline support landed in slice C-4-a-1; rational NURBS support
    //! (native rational `closest_point` + `tangent` on `NurbsCurve2d`)
    //! landed in slice C-4-a-2.
    #![allow(clippy::float_cmp)]
    #![allow(clippy::expect_used)]

    use super::*;
    use crate::sketch2d::constraints::{ConstraintPriority, ConstraintType};
    use crate::sketch2d::spline2d::Spline2dId;
    use crate::sketch2d::{Circle2dId, Ellipse2dId, Line2dId, Point2dId, Rectangle2dId};

    // ────────────────────────────── helpers ───────────────────────────

    fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    fn point_ref() -> EntityRef {
        EntityRef::Point(Point2dId::new())
    }

    fn line_ref() -> EntityRef {
        EntityRef::Line(Line2dId::new())
    }

    fn circle_ref() -> EntityRef {
        EntityRef::Circle(Circle2dId::new())
    }

    fn rect_ref() -> EntityRef {
        EntityRef::Rectangle(Rectangle2dId::new())
    }

    fn arc_ref() -> EntityRef {
        EntityRef::Arc(crate::sketch2d::Arc2dId::new())
    }

    fn ellipse_ref() -> EntityRef {
        EntityRef::Ellipse(Ellipse2dId::new())
    }

    fn spline_ref() -> EntityRef {
        EntityRef::Spline(Spline2dId::new())
    }

    fn polyline_ref() -> EntityRef {
        EntityRef::Polyline(crate::sketch2d::Polyline2dId::new())
    }

    /// Build the clamped-uniform B-spline state used by the
    /// `point_on_bspline_*` tests: degree-2, four control points at
    /// (0,0), (1,2), (2,0), (3,2), open-uniform knot vector
    /// `[0, 0, 0, 0.5, 1, 1, 1]`. The curve interpolates the first
    /// and last control points (clamped endpoints) and bulges between
    /// them, which gives a non-degenerate tangent at every interior
    /// parameter.
    fn sample_bspline_state() -> EntityState {
        let control_points = vec![
            Point2d::new(0.0, 0.0),
            Point2d::new(1.0, 2.0),
            Point2d::new(2.0, 0.0),
            Point2d::new(3.0, 2.0),
        ];
        let knots = vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0];
        EntityState::spline_bspline(2, control_points, knots, false)
    }

    fn coincident(p1: EntityRef, p2: EntityRef) -> Constraint {
        Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![p1, p2],
            ConstraintPriority::High,
        )
    }

    fn distance(p1: EntityRef, p2: EntityRef, d: f64) -> Constraint {
        Constraint::new_dimensional(
            DimensionalConstraint::Distance(d),
            vec![p1, p2],
            ConstraintPriority::High,
        )
    }

    // ─────────── RED: silent-DOF-lie / inert-residual regression ───────
    //
    // Before the inert-constraint fix these constraints were DOF-counted
    // but their residual body was `_ => vec![0.0]` — a violated constraint
    // reported ZERO residual, so the solver called the sketch solved. Each
    // test below evaluates the constraint on a configuration that VIOLATES
    // it and asserts the residual is non-zero. They fail (residual 0) on the
    // inert implementation and pass once the real equation is wired in.

    fn residual_mag(errs: &[f64]) -> f64 {
        errs.iter().map(|e| e * e).sum::<f64>().sqrt()
    }

    #[test]
    fn red_diameter_residual_nonzero_when_violated() {
        let s = ConstraintSolver::new();
        let c = circle_ref();
        // radius 3 → diameter 6, but we demand diameter 10 (violated by 4).
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 3.0, false, false),
        );
        let errs = s.evaluate_dimensional_constraint(&DimensionalConstraint::Diameter(10.0), &[c]);
        assert!(
            residual_mag(&errs) > 1e-9,
            "Diameter must produce a non-zero residual when violated, got {errs:?}"
        );
    }

    #[test]
    fn red_length_residual_nonzero_when_violated() {
        let s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let line = line_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), false)); // length 5
        s.add_entity(line, EntityState::segment_between(a, b));
        let errs = s.evaluate_dimensional_constraint(&DimensionalConstraint::Length(10.0), &[line]);
        assert!(
            residual_mag(&errs) > 1e-9,
            "Length must produce a non-zero residual when violated, got {errs:?}"
        );
    }

    #[test]
    fn red_area_residual_nonzero_when_violated() {
        let s = ConstraintSolver::new();
        let c = circle_ref();
        // area = π·2² ≈ 12.566, demand 100 (violated).
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        let errs = s.evaluate_dimensional_constraint(&DimensionalConstraint::Area(100.0), &[c]);
        assert!(
            residual_mag(&errs) > 1e-9,
            "Area must produce a non-zero residual when violated, got {errs:?}"
        );
    }

    // ── GREEN: real residual drives the solver to satisfy the constraint ──

    fn residual_of(s: &ConstraintSolver, c: &Constraint) -> f64 {
        residual_mag(&s.evaluate_constraint_error(c))
    }

    #[test]
    fn diameter_solver_drives_radius_to_target() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        // Centre fixed, radius free. Diameter(10) ⇒ radius 5.
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 3.0, true, false),
        );
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Diameter(10.0),
            vec![c],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let r = s.get_circle_radius(&c).expect("radius");
        assert!(approx_eq(r, 5.0, 1e-6), "radius should solve to 5, got {r}");
        assert!(residual_of(&s, &con) < 1e-6);
    }

    #[test]
    fn length_solver_drives_segment_to_target() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let line = line_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), true)); // anchor fixed
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), false)); // free (len 5)
        s.add_entity(line, EntityState::segment_between(a, b));
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Length(10.0),
            vec![line],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let len = s.get_line_length(&line).expect("length");
        assert!(
            approx_eq(len, 10.0, 1e-6),
            "length should solve to 10, got {len}"
        );
    }

    #[test]
    fn area_solver_drives_radius() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, true, false),
        );
        let target = 100.0;
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Area(target),
            vec![c],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let r = s.get_circle_radius(&c).expect("radius");
        let expected = (target / std::f64::consts::PI).sqrt();
        assert!(
            approx_eq(r, expected, 1e-5),
            "radius should solve to {expected}, got {r}"
        );
    }

    #[test]
    fn curvature_solver_drives_radius() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 5.0, true, false),
        );
        // κ = 0.5 ⇒ r = 2.
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Curvature(0.5),
            vec![c],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let r = s.get_circle_radius(&c).expect("radius");
        assert!(approx_eq(r, 2.0, 1e-5), "radius should solve to 2, got {r}");
    }

    #[test]
    fn center_of_mass_solver_moves_circle_centre() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        // Centre free at (1,1); pin centroid to (0,0).
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(1.0, 1.0), 2.0, false, true),
        );
        let con = Constraint::new_dimensional(
            DimensionalConstraint::CenterOfMass { x: 0.0, y: 0.0 },
            vec![c],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let centre = s.get_circle_center(&c).expect("centre");
        assert!(
            approx_eq(centre.x, 0.0, 1e-6) && approx_eq(centre.y, 0.0, 1e-6),
            "centre should solve to origin, got {centre:?}"
        );
    }

    #[test]
    fn aspect_ratio_residual_nonzero_then_solves_for_rectangle() {
        let mut s = ConstraintSolver::new();
        let r = rect_ref();
        // width 1, height 1 (ratio 1); demand ratio 2. Width free.
        s.add_entity(
            r,
            EntityState::rectangle(
                Point2d::new(0.0, 0.0),
                1.0,
                1.0,
                0.0,
                true,
                false,
                true,
                true,
            ),
        );
        let con = Constraint::new_dimensional(
            DimensionalConstraint::AspectRatio(2.0),
            vec![r],
            ConstraintPriority::High,
        );
        assert!(
            residual_of(&s, &con) > 1e-9,
            "ratio 1 vs demanded 2 must be violated"
        );
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        assert!(residual_of(&s, &con) < 1e-6, "aspect-ratio should solve");
    }

    #[test]
    fn equal_area_residual_nonzero_when_radii_differ() {
        let s = ConstraintSolver::new();
        let c1 = circle_ref();
        let c2 = circle_ref();
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(9.0, 0.0), 3.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::EqualArea, &[c1, c2]);
        assert!(
            residual_mag(&errs) > 1e-9,
            "unequal areas must be nonzero, got {errs:?}"
        );
    }

    #[test]
    fn centroid_constraint_pins_point_to_circle_centre() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let c = circle_ref();
        s.add_entity(p, EntityState::point(Point2d::new(4.0, 4.0), false));
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, true, true),
        );
        let con = Constraint::new_geometric(
            GeometricConstraint::Centroid,
            vec![p, c],
            ConstraintPriority::High,
        );
        // 2 residual rows, matching `constraint_error_count`.
        assert_eq!(s.evaluate_constraint_error(&con).len(), 2);
        assert!(residual_of(&s, &con) > 1e-9, "point off centre is violated");
        s.set_constraints(vec![con.clone()]);
        let _ = s.solve();
        let pos = s.get_point_position(&p).expect("point");
        assert!(
            approx_eq(pos.x, 0.0, 1e-6) && approx_eq(pos.y, 0.0, 1e-6),
            "point should land on centre, got {pos:?}"
        );
    }

    #[test]
    fn constraint_error_count_matches_evaluated_rows_for_every_kind() {
        // THE row-budget contract: `constraint_error_count` must equal
        // the length `evaluate_constraint_error` actually returns —
        // `compute_jacobian` allocates rows from the former and writes
        // rows from the latter, so any mismatch is an out-of-bounds
        // index (or a silently truncated Jacobian). Five kinds
        // (Concentric, Symmetric, Midpoint, SmoothTangent,
        // CurvatureContinuity's malformed-arity arm) shipped with the
        // budget latently wrong and panicked the first time they were
        // solved — exposed by the Slice-6 mirror op. This pin covers a
        // representative constraint of EVERY variant so the contract
        // cannot regress silently.
        let mut s = ConstraintSolver::new();
        let p1 = point_ref();
        let p2 = point_ref();
        let p3 = point_ref();
        let l1 = line_ref();
        let l2 = line_ref();
        let c1 = circle_ref();
        let c2 = circle_ref();
        let r1 = rect_ref();
        s.add_entity(p1, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(p2, EntityState::point(Point2d::new(4.0, 0.0), false));
        s.add_entity(p3, EntityState::point(Point2d::new(2.0, 3.0), false));
        s.add_entity(
            l1,
            EntityState::line(
                Point2d::new(0.0, 0.0),
                Vector2d::new(1.0, 0.0),
                false,
                false,
            ),
        );
        s.add_entity(
            l2,
            EntityState::line(
                Point2d::new(0.0, 5.0),
                Vector2d::new(1.0, 1.0),
                false,
                false,
            ),
        );
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(1.0, 1.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(6.0, 1.0), 3.0, false, false),
        );
        s.add_entity(
            r1,
            EntityState::rectangle(
                Point2d::new(0.0, 0.0),
                4.0,
                2.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let a1 = arc_ref();
        let a2 = arc_ref();
        s.add_entity(
            a1,
            EntityState::arc(Point2d::new(5.0, 2.0), 2.5, 0.5, 2.0, false, false, false)
                .with_arc_ccw(true),
        );
        s.add_entity(
            a2,
            EntityState::arc(Point2d::new(-5.0, 2.0), 2.5, 1.1, 2.6, false, false, false)
                .with_arc_ccw(true),
        );

        use ConstraintPriority::High;
        let battery: Vec<Constraint> = vec![
            Constraint::new_geometric(GeometricConstraint::Coincident, vec![p1, p2], High),
            Constraint::new_geometric(GeometricConstraint::Parallel, vec![l1, l2], High),
            Constraint::new_geometric(GeometricConstraint::Perpendicular, vec![l1, l2], High),
            Constraint::new_geometric(GeometricConstraint::Tangent, vec![l1, c1], High),
            Constraint::new_geometric(GeometricConstraint::Concentric, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::Equal, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::Horizontal, vec![l1], High),
            Constraint::new_geometric(GeometricConstraint::Vertical, vec![l1], High),
            Constraint::new_geometric(GeometricConstraint::Symmetric, vec![p1, p2, l1], High),
            // Arc-pair Symmetric: 4 rows (SKETCH-DCM #45 follow-ups A).
            Constraint::new_geometric(GeometricConstraint::Symmetric, vec![a1, a2, l1], High),
            Constraint::new_geometric(GeometricConstraint::PointOnCurve, vec![p1, l1], High),
            Constraint::new_geometric(GeometricConstraint::Midpoint, vec![p3, l1], High),
            Constraint::new_geometric(GeometricConstraint::Collinear, vec![p1, p2, p3], High),
            Constraint::new_geometric(GeometricConstraint::SmoothTangent, vec![l1, l2], High),
            Constraint::new_geometric(GeometricConstraint::CurvatureContinuity, vec![c1, c2], High),
            // Malformed arity — the fallback arm must budget like the
            // well-formed one.
            Constraint::new_geometric(GeometricConstraint::CurvatureContinuity, vec![c1], High),
            Constraint::new_geometric(GeometricConstraint::Offset, vec![l1, l2], High),
            Constraint::new_geometric(GeometricConstraint::Offset, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::Offset, vec![p1, c1], High),
            Constraint::new_geometric(GeometricConstraint::MultiTangent, vec![l1, c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::MultiTangent, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::EqualArea, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::EqualPerimeter, vec![c1, c2], High),
            Constraint::new_geometric(GeometricConstraint::Centroid, vec![p1, c1], High),
            Constraint::new_geometric(GeometricConstraint::CurvatureExtremum, vec![c1], High),
            Constraint::new_geometric(
                GeometricConstraint::IntersectionAngle(1.0),
                vec![l1, l2, p1],
                High,
            ),
            Constraint::new_geometric(GeometricConstraint::ContactConstraint, vec![c1, c2], High),
            Constraint::new_dimensional(DimensionalConstraint::Distance(4.0), vec![p1, p2], High),
            Constraint::new_dimensional(DimensionalConstraint::Angle(1.0), vec![l1, l2], High),
            Constraint::new_dimensional(DimensionalConstraint::Radius(2.0), vec![c1], High),
            Constraint::new_dimensional(DimensionalConstraint::Diameter(4.0), vec![c1], High),
            Constraint::new_dimensional(DimensionalConstraint::Length(4.0), vec![l1], High),
            Constraint::new_dimensional(DimensionalConstraint::XCoordinate(0.0), vec![p1], High),
            Constraint::new_dimensional(DimensionalConstraint::YCoordinate(0.0), vec![p1], High),
            Constraint::new_dimensional(DimensionalConstraint::Area(4.0), vec![c1], High),
            Constraint::new_dimensional(DimensionalConstraint::Perimeter(8.0), vec![c1], High),
            Constraint::new_dimensional(DimensionalConstraint::ArcLength(3.0), vec![c1], High),
            // Foot-to-foot arc length along an arc rail (follow-ups A).
            Constraint::new_dimensional(
                DimensionalConstraint::ArcLength(3.0),
                vec![a1, p1, p2],
                High,
            ),
            Constraint::new_dimensional(DimensionalConstraint::Curvature(0.5), vec![c1], High),
            Constraint::new_dimensional(DimensionalConstraint::Slope(1.0), vec![l1], High),
            Constraint::new_dimensional(
                DimensionalConstraint::OffsetDistance(2.0),
                vec![l1, l2],
                High,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::OffsetDistance(2.0),
                vec![c1, c2],
                High,
            ),
            Constraint::new_dimensional(DimensionalConstraint::AspectRatio(2.0), vec![r1], High),
            Constraint::new_dimensional(
                DimensionalConstraint::MinDistance(1.0),
                vec![p1, p2],
                High,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::MaxDistance(9.0),
                vec![p1, p2],
                High,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::MomentOfInertia(1.0),
                vec![c1],
                High,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::CenterOfMass { x: 1.0, y: 1.0 },
                vec![c1],
                High,
            ),
        ];
        for con in &battery {
            let budget = s.constraint_error_count(con);
            let rows = s.evaluate_constraint_error(con).len();
            assert_eq!(
                budget, rows,
                "row budget must match evaluated rows for {:?} on {:?}",
                con.constraint_type, con.entities
            );
        }
    }

    #[test]
    fn unsupported_constraint_refuses_solve_and_reports_violation() {
        // MomentOfInertia is recognised but has no residual equation. It
        // must NOT be silently reported as satisfied: the solver emits an
        // irreducible residual and never converges, and it removes 0 DOF.
        // (Fixture migrated from MinDistance when SKETCH-DCM #45 Slice 6
        // gave the inequalities real one-sided residuals — this pin
        // guards the REMAINING refuse set.)
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), true));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), true));
        let con = Constraint::new_dimensional(
            DimensionalConstraint::MomentOfInertia(5.0),
            vec![a, b],
            ConstraintPriority::High,
        );
        // Irreducible non-zero residual (the refusal marker).
        let errs = s.evaluate_constraint_error(&con);
        assert!(
            residual_mag(&errs) > 1e-3,
            "unsupported constraint must not read as satisfied"
        );
        // Removes zero DOF — cannot fake a fully-constrained verdict.
        assert_eq!(con.degrees_of_freedom_removed(), 0);
        assert!(!con.constraint_type.is_numerically_enforced());
        s.set_constraints(vec![con.clone()]);
        let r = s.solve();
        assert!(
            !matches!(r.status, SolverStatus::Converged { .. }),
            "solver must never claim Converged for an unsupported constraint: {:?}",
            r.status
        );
        assert!(
            !r.violations.is_empty(),
            "unsupported constraint must surface as a violation"
        );
    }

    // ───────────────────── A. Lifecycle & configuration ───────────────

    #[test]
    fn solver_new_has_zero_entities_and_constraints() {
        let s = ConstraintSolver::new();
        assert_eq!(s.entity_state.len(), 0);
        assert_eq!(s.constraints.len(), 0);
        assert_eq!(s.dependency_graph.len(), 0);
    }

    #[test]
    fn solver_default_max_iterations_is_100() {
        let s = ConstraintSolver::new();
        assert_eq!(s.max_iterations, 100);
    }

    #[test]
    fn solver_default_tolerance_is_1e_minus_10() {
        let s = ConstraintSolver::new();
        assert_eq!(s.tolerance, 1e-10);
    }

    #[test]
    fn set_max_iterations_updates_field() {
        let mut s = ConstraintSolver::new();
        s.set_max_iterations(42);
        assert_eq!(s.max_iterations, 42);
    }

    #[test]
    fn set_tolerance_updates_field() {
        let mut s = ConstraintSolver::new();
        s.set_tolerance(1e-3);
        assert_eq!(s.tolerance, 1e-3);
    }

    #[test]
    fn add_entity_inserts_into_dashmap() {
        let s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(1.0, 2.0), false));
        assert!(s.entity_state.contains_key(&p));
    }

    #[test]
    fn set_constraints_builds_dependency_graph() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let c = coincident(a, b);
        let cid = c.id;
        s.set_constraints(vec![c]);
        let deps = s.dependency_graph.get(&cid).expect("graph entry");
        assert!(deps.contains(&a));
        assert!(deps.contains(&b));
    }

    // ────────────────── B. Convergence-status enumeration ─────────────

    #[test]
    fn empty_system_converges_immediately() {
        let mut s = ConstraintSolver::new();
        let r = s.solve();
        match r.status {
            SolverStatus::Converged { iterations, .. } => assert_eq!(iterations, 0),
            other => panic!("expected Converged, got {:?}", other),
        }
    }

    #[test]
    fn coincident_two_free_points_converges() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(2.0, 0.0), false));
        s.set_constraints(vec![coincident(a, b)]);
        let r = s.solve();
        // The system is under-constrained (4 DOF, 2 equations), so
        // check_constraint_count reports it before iteration starts.
        assert!(matches!(
            r.status,
            SolverStatus::UnderConstrained { .. } | SolverStatus::Converged { .. }
        ));
    }

    #[test]
    fn coincident_one_free_one_fixed_converges_to_fixed() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), true));
        s.set_constraints(vec![coincident(a, b)]);
        let r = s.solve();
        match r.status {
            SolverStatus::Converged { final_error, .. } => {
                assert!(final_error < 1e-8, "final_error={}", final_error);
            }
            other => panic!("expected Converged, got {:?}", other),
        }
    }

    #[test]
    fn loose_tolerance_converges_in_zero_iterations() {
        let mut s = ConstraintSolver::new();
        s.set_tolerance(1.0); // anything finite is "good enough"
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(0.5, 0.5), true));
        s.set_constraints(vec![coincident(a, b)]);
        let r = s.solve();
        if let SolverStatus::Converged { iterations, .. } = r.status {
            assert_eq!(iterations, 0);
        } // else under-constrained — also acceptable: nothing to do
    }

    #[test]
    fn over_constrained_emits_status() {
        // 1 free point (DOF=2) with 5 X-coordinate constraints (DOF removed = 5).
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(0.0, 0.0), false));
        let constraints: Vec<Constraint> = (0..5)
            .map(|_| {
                Constraint::new_dimensional(
                    DimensionalConstraint::XCoordinate(1.0),
                    vec![p],
                    ConstraintPriority::High,
                )
            })
            .collect();
        s.set_constraints(constraints);
        let r = s.solve();
        match r.status {
            SolverStatus::OverConstrained {
                conflicting_constraints,
            } => {
                assert_eq!(conflicting_constraints, 3);
            }
            other => panic!("expected OverConstrained, got {:?}", other),
        }
    }

    #[test]
    fn under_constrained_emits_status() {
        // 2 free points (DOF=4) with no constraints.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 1.0), false));
        let r = s.solve();
        match r.status {
            SolverStatus::UnderConstrained { degrees_of_freedom } => {
                assert_eq!(degrees_of_freedom, 4);
            }
            other => panic!("expected UnderConstrained, got {:?}", other),
        }
    }

    #[test]
    fn fixed_point_has_zero_dof() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(1.0, 2.0), true));
        assert_eq!(s.count_degrees_of_freedom(), 0);
    }

    #[test]
    fn free_circle_has_three_dof() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 1.0, false, false),
        );
        assert_eq!(s.count_degrees_of_freedom(), 3);
    }

    // ──────────────── C. Geometric-constraint evaluators ──────────────

    #[test]
    fn coincident_error_is_xy_difference() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(1.0, 2.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(4.0, 7.0), false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[a, b]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], -5.0, 1e-12));
    }

    #[test]
    fn coincident_zero_when_collocated() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(2.0, 3.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(2.0, 3.0), false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[a, b]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
        assert!(approx_eq(errs[1], 0.0, 1e-12));
    }

    #[test]
    fn parallel_lines_error_zero_for_aligned_directions() {
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(
                Point2d::new(3.0, 4.0),
                Vector2d::new(2.0, 0.0),
                false,
                false,
            ),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Parallel, &[l1, l2]);
        assert_eq!(errs.len(), 1);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
    }

    #[test]
    fn perpendicular_lines_error_zero_for_orthogonal_directions() {
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_Y, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Perpendicular, &[l1, l2]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
    }

    // ──────────── Angle constraint residual (KittyCAD/ezpz #244) ────────────
    // The residual must be SINGLE-VALUED — zero only at the target angle θ,
    // not at θ+π. A scalar cross/dot residual (`sin(Δ−θ)`) is zero at both
    // and lets a solve slip to the antiparallel branch (the bug ezpz fixed in
    // `PointsAtAngle`). We mirror their magnitude-scaled vector residual
    // `(|d1|+|d2|)/2 · (d2_hat − R(θ)·d1_hat)`.

    #[test]
    fn intersection_angle_residual_zero_at_target() {
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        // d1 at 0°, d2 at 90°, target 90° → satisfied.
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(0.0, 1.0), false, false),
        );
        let errs = s.evaluate_geometric_constraint(
            &GeometricConstraint::IntersectionAngle(std::f64::consts::FRAC_PI_2),
            &[l1, l2],
        );
        assert_eq!(errs.len(), 2);
        assert!(
            approx_eq(errs[0], 0.0, 1e-12) && approx_eq(errs[1], 0.0, 1e-12),
            "{errs:?}"
        );
    }

    #[test]
    fn intersection_angle_rejects_antiparallel_branch() {
        // d1 at 0°, d2 at −90° (flipped), target +90°. The true signed
        // separation is −90°, NOT +90°, so the residual MUST be large. A
        // naive sin(Δ−θ) scalar reads sin(−180°)=0 here (false-satisfied);
        // the vector residual reads ‖(0,−2)‖ = 2.
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(0.0, -1.0), false, false),
        );
        let errs = s.evaluate_geometric_constraint(
            &GeometricConstraint::IntersectionAngle(std::f64::consts::FRAC_PI_2),
            &[l1, l2],
        );
        let norm = (errs[0] * errs[0] + errs[1] * errs[1]).sqrt();
        assert!(
            norm > 1.0,
            "antiparallel must not read as satisfied: {errs:?} (norm {norm})"
        );
    }

    #[test]
    fn dimensional_angle_residual_agrees_with_intersection_angle() {
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        // Non-unit directions to exercise the magnitude scaling; d2 is at 45°.
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(2.0, 0.0), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 1.0), false, false),
        );
        let theta = std::f64::consts::FRAC_PI_4;
        let g = s.evaluate_geometric_constraint(
            &GeometricConstraint::IntersectionAngle(theta),
            &[l1, l2],
        );
        let d = s.evaluate_dimensional_constraint(&DimensionalConstraint::Angle(theta), &[l1, l2]);
        assert_eq!(g.len(), 2);
        assert_eq!(d.len(), 2);
        assert!(approx_eq(g[0], d[0], 1e-12) && approx_eq(g[1], d[1], 1e-12));
        // d1 at 0°, d2 at 45°, target 45° → satisfied.
        assert!(
            approx_eq(g[0], 0.0, 1e-12) && approx_eq(g[1], 0.0, 1e-12),
            "{g:?}"
        );
    }

    #[test]
    fn angle_constraint_error_count_matches_evaluator() {
        let s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        let ia = Constraint::new_geometric(
            GeometricConstraint::IntersectionAngle(1.0),
            vec![l1, l2],
            ConstraintPriority::Required,
        );
        let da = Constraint::new_dimensional(
            DimensionalConstraint::Angle(1.0),
            vec![l1, l2],
            ConstraintPriority::Required,
        );
        assert_eq!(
            s.constraint_error_count(&ia),
            s.evaluate_constraint_error(&ia).len()
        );
        assert_eq!(
            s.constraint_error_count(&da),
            s.evaluate_constraint_error(&da).len()
        );
        assert_eq!(s.constraint_error_count(&ia), 2);
        assert_eq!(s.constraint_error_count(&da), 2);
    }

    #[test]
    fn angle_constraint_solves_to_target_not_supplement() {
        // Free line nudged from ~6° toward a 60° angle against a pinned
        // reference line. A single-valued residual converges to 60° — not the
        // antiparallel 240° (which a cross/dot residual would also accept).
        let mut s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), true, true),
        );
        // Point pinned, direction free: the angle is the only free DOF.
        s.add_entity(
            l2,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.1), true, false),
        );
        let target = std::f64::consts::FRAC_PI_3; // 60°
        let c = Constraint::new_dimensional(
            DimensionalConstraint::Angle(target),
            vec![l1, l2],
            ConstraintPriority::Required,
        );
        s.set_constraints(vec![c]);
        let _ = s.solve();
        let d1 = s.get_line_direction(&l1).expect("l1 dir");
        let d2 = s.get_line_direction(&l2).expect("l2 dir");
        let solved = d1.signed_angle_to(&d2).expect("signed angle");
        assert!(
            approx_eq(solved, target, 1e-3),
            "solved angle {solved} rad, expected {target}"
        );
    }

    #[test]
    fn horizontal_error_is_dir_y() {
        let mut s = ConstraintSolver::new();
        let l = line_ref();
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.5), false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Horizontal, &[l]);
        assert!(approx_eq(errs[0], 0.5, 1e-12));
    }

    #[test]
    fn vertical_error_is_dir_x() {
        let mut s = ConstraintSolver::new();
        let l = line_ref();
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(0.25, 1.0), false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Vertical, &[l]);
        assert!(approx_eq(errs[0], 0.25, 1e-12));
    }

    #[test]
    fn tangent_line_circle_error_perp_distance_minus_radius() {
        // Line along x-axis through origin; circle at (0, 5), r = 3.
        // Perpendicular distance from circle center to line = 5; error = 5 - 3 = 2.
        let mut s = ConstraintSolver::new();
        let l = line_ref();
        let c = circle_ref();
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 5.0), 3.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Tangent, &[l, c]);
        assert!(approx_eq(errs[0], 2.0, 1e-12));
    }

    #[test]
    fn concentric_circles_error_is_center_diff() {
        let mut s = ConstraintSolver::new();
        let c1 = circle_ref();
        let c2 = circle_ref();
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(1.0, 2.0), 5.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(4.0, 6.0), 5.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Concentric, &[c1, c2]);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], -4.0, 1e-12));
    }

    #[test]
    fn equal_circles_error_is_radius_diff() {
        let mut s = ConstraintSolver::new();
        let c1 = circle_ref();
        let c2 = circle_ref();
        s.add_entity(c1, EntityState::circle(Point2d::ORIGIN, 7.0, false, false));
        s.add_entity(c2, EntityState::circle(Point2d::ORIGIN, 4.0, false, false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Equal, &[c1, c2]);
        assert!(approx_eq(errs[0], 3.0, 1e-12));
    }

    #[test]
    fn point_on_line_zero_error_when_on_line() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let l = line_ref();
        s.add_entity(p, EntityState::point(Point2d::new(5.0, 0.0), false));
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, l]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
    }

    #[test]
    fn point_on_line_nonzero_error_when_off_line() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let l = line_ref();
        s.add_entity(p, EntityState::point(Point2d::new(5.0, 3.0), false));
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, l]);
        assert!(errs[0].abs() > 1e-6);
    }

    #[test]
    fn point_on_circle_error_dist_minus_radius() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let c = circle_ref();
        s.add_entity(p, EntityState::point(Point2d::new(5.0, 0.0), false));
        s.add_entity(c, EntityState::circle(Point2d::ORIGIN, 3.0, false, false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, c]);
        assert!(approx_eq(errs[0], 2.0, 1e-12));
    }

    // PointOnCurve · B-Spline (slice C-4-a). The residual is the
    // signed perpendicular distance from the point to the spline's
    // closest-point foot, computed via `BSpline2d::closest_point` +
    // tangent dispatch. NURBS support is deferred to a sibling
    // slice that lands a native rational `closest_point` on
    // `NurbsCurve2d`.

    #[test]
    fn point_on_bspline_zero_error_when_on_curve() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        // Clamped endpoint: the spline interpolates control_points[0]
        // = (0, 0), so a point exactly there sits on the curve.
        s.add_entity(p, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(sp, sample_bspline_state());
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, sp]);
        // closest_point's Newton refinement converges to a tight
        // residual; the foot snaps to (0, 0) and the perpendicular
        // distance is at numerical noise.
        assert!(errs[0].abs() < 1e-8);
    }

    #[test]
    fn point_on_bspline_nonzero_error_when_off_curve() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        // (1.5, -3.0) sits well below the curve (which lies at y ≥ 0
        // across the entire parameter range). The signed residual
        // should be large in magnitude — the exact sign depends on
        // the tangent's CCW orientation at the foot, so assert only
        // on magnitude.
        s.add_entity(p, EntityState::point(Point2d::new(1.5, -3.0), false));
        s.add_entity(sp, sample_bspline_state());
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, sp]);
        assert!(
            errs[0].abs() > 1.0,
            "expected large off-curve residual, got {}",
            errs[0]
        );
    }

    /// G7 — mutation-proof regression pin for the stationarity gate,
    /// using a genuinely hard fixture (a tight 270°-ish "C" curl —
    /// degree-3, control points at (10,0), (10,10), (-10,10),
    /// (-10,0) — high curvature enough that the coarse-scan seed
    /// lands well outside a single Newton step's basin).
    ///
    /// Verified empirically (executor RED-first pass, raw output in
    /// the task report): forcing the loop's iteration cap from 30
    /// down to 1 makes `spline_foot(&geometry, (2.0, -1.0))`
    /// genuinely non-converge — `u=0.25`, residual `f=-10.3125`
    /// against a bound of `6.01e-6` at that station (a ~1.7-million×
    /// violation). Pre-gate code (no stationarity check at all, the
    /// historical bug) returned that as `Some((6.875, 5.625), 0.25)`
    /// — a foot nowhere near the true closest point, presented as
    /// exact. With the gate present (this fn, unmodified) the SAME
    /// cap=1 input correctly refuses (`None`). Restoring the real
    /// cap=30 converges the SAME point to a materially different,
    /// legitimate foot: `Some((4.999, 6.596), u=0.326)` — proving the
    /// cap, not the point, was the non-convergence cause.
    ///
    /// This test pins the cap=30 (real, shipped) side of that
    /// story: a point whose seed needs genuine Newton refinement
    /// must still resolve to `Some` with a real stationarity residual
    /// once enough iterations run.
    #[test]
    fn spline_foot_hard_curl_converges_with_full_iteration_budget() {
        let geometry = Spline2d::BSpline(
            BSpline2d::new(
                3,
                vec![
                    Point2d::new(10.0, 0.0),
                    Point2d::new(10.0, 10.0),
                    Point2d::new(-10.0, 10.0),
                    Point2d::new(-10.0, 0.0),
                ],
                vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            )
            .expect("bspline"),
        );
        let p = Point2d::new(2.0, -1.0);
        let (foot, u) = spline_foot(&geometry, &p)
            .expect("the full 30-iteration budget must converge this hard fixture, not refuse");
        // Cross-check: the returned foot really is stationary — verify
        // f = (C(u) - p)·C'(u) is tiny against the same scale-aware
        // bound spline_foot itself applies, using the geometry's own
        // derivatives rather than trusting the internal computation.
        let (_, d1, _) = geometry.derivatives2(u).expect("derivatives");
        let rx = foot.x - p.x;
        let ry = foot.y - p.y;
        let f = rx * d1.x + ry * d1.y;
        let speed_sq = d1.x * d1.x + d1.y * d1.y;
        let r_mag = (rx * rx + ry * ry).sqrt();
        let bound = STRICT_TOLERANCE.distance() * speed_sq.max(1.0) * r_mag.max(1.0);
        assert!(
            f.abs() <= bound,
            "returned foot must be genuinely stationary: |f|={} > bound={} (u={u}, foot={foot:?})",
            f.abs(),
            bound
        );
    }

    /// G7 — an ordinary interior foot (well-conditioned: the point is
    /// off-curve but its true foot sits strictly inside the parameter
    /// range) must still resolve to `Some`, not refuse. Mutation-proof
    /// companion to the stationarity gate: over-tightening the bound
    /// (or applying it unconditionally, including at endpoints) would
    /// make this — and every currently-passing `PointOnCurve` /
    /// continuity spline fixture — a false refusal.
    #[test]
    fn spline_foot_accepts_well_conditioned_interior_point() {
        let geometry = Spline2d::BSpline(
            BSpline2d::new(
                2,
                vec![
                    Point2d::new(0.0, 0.0),
                    Point2d::new(1.0, 2.0),
                    Point2d::new(2.0, 0.0),
                    Point2d::new(3.0, 2.0),
                ],
                vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
            )
            .expect("bspline"),
        );
        let p = Point2d::new(1.5, 1.0);
        let result = spline_foot(&geometry, &p);
        assert!(
            result.is_some(),
            "a well-conditioned interior foot must resolve, not refuse"
        );
        let (_, u) = result.expect("checked Some above");
        assert!(
            u > 1e-6 && u < 1.0 - 1e-6,
            "expected the foot to land in the curve interior, got u={u}"
        );
    }

    /// G7 — the stationarity check applies ONLY to interior feet. A
    /// point positioned past the curve's start (its true unconstrained
    /// closest point is an EXTRAPOLATION beyond `u0`) legitimately has
    /// a large, nonzero `f(u0) = (C(u0) − P) · C'(u0)` once Newton
    /// clamps to the boundary — that is the correct constrained
    /// optimum, not a convergence failure. This is the false-refuse
    /// shape the interior gate exists to avoid (empirically observed
    /// via `ROSHERA_SPLINE_FOOT_TRACE` against the SKETCH-DCM #45
    /// Slice 6/7 fixtures: a real boundary foot with `|f| = 18`
    /// against `|C'|² = 80` — clearing no reasonable UNGATED bound).
    ///
    /// Uses a straight-line-equivalent cubic (collinear control
    /// points, so the curve is exactly the segment `(0,0)..(10,0)`)
    /// for a hand-verifiable boundary case: `p = (-5, 0)` is 5 units
    /// before the segment start, so the true closest point is the
    /// clamped endpoint `u = 0`, `C(0) = (0, 0)`, with
    /// `r = C(0) − p = (5, 0)` manifestly NOT perpendicular to the
    /// curve's rightward tangent there (`f = r·C'(0) > 0`).
    #[test]
    fn spline_foot_accepts_large_residual_at_clamped_boundary() {
        let geometry = Spline2d::BSpline(
            BSpline2d::new(
                3,
                vec![
                    Point2d::new(0.0, 0.0),
                    Point2d::new(3.0, 0.0),
                    Point2d::new(7.0, 0.0),
                    Point2d::new(10.0, 0.0),
                ],
                vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            )
            .expect("bspline"),
        );
        let p = Point2d::new(-5.0, 0.0);
        let result = spline_foot(&geometry, &p);
        let (foot, u) = result.expect(
            "a clamped-boundary foot with a legitimately large residual must still resolve",
        );
        assert!(u < 1e-6, "expected the foot clamped to u=0, got u={u}");
        assert!(
            (foot.x - 0.0).abs() < 1e-6 && (foot.y - 0.0).abs() < 1e-6,
            "expected the foot at the segment start (0,0), got {foot:?}"
        );
    }

    #[test]
    fn point_on_bspline_emits_single_residual() {
        // PointOnCurve has a single-residual contract regardless of
        // curve kind — `constraint_error_count` returns 1 for every
        // non-Equal geometric constraint, so the spline arm must
        // not break that invariant.
        let s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        s.add_entity(p, EntityState::point(Point2d::new(1.5, -3.0), false));
        s.add_entity(sp, sample_bspline_state());
        let c = Constraint::new_geometric(
            GeometricConstraint::PointOnCurve,
            vec![p, sp],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&c), 1);
    }

    #[test]
    fn spline_bspline_dof_equals_two_per_control_point() {
        // Four control points × 2 free coords = 8 DOFs when nothing
        // is pinned. Matches `ParametricSpline2d::degrees_of_freedom`
        // for the non-rational case.
        let s = ConstraintSolver::new();
        let sp = spline_ref();
        s.add_entity(sp, sample_bspline_state());
        assert_eq!(s.count_degrees_of_freedom(), 8);
    }

    #[test]
    fn spline_bspline_fixed_flag_pins_all_control_points() {
        // Passing `fixed_control_points = true` to `spline_bspline`
        // pins every (x, y) pair, removing all DOFs the solver could
        // move. Matches the rectangle / ellipse "fix everything"
        // convention.
        let s = ConstraintSolver::new();
        let sp = spline_ref();
        let control_points = vec![
            Point2d::new(0.0, 0.0),
            Point2d::new(1.0, 0.0),
            Point2d::new(2.0, 0.0),
        ];
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        s.add_entity(
            sp,
            EntityState::spline_bspline(2, control_points, knots, true),
        );
        assert_eq!(s.count_degrees_of_freedom(), 0);
    }

    #[test]
    fn spline_get_entity_updates_returns_parameters() {
        // The Spline arm in `get_entity_updates` already emits
        // `EntityUpdate::Parameters(state.parameters.clone())`
        // (pre-dates C-4-a). Pin that contract: the byte-for-byte
        // parameter layout must equal the constructor's pack order
        // so downstream consumers (sketch_solver) can unpack
        // control points by stride-2 indexing.
        let s = ConstraintSolver::new();
        let sp = spline_ref();
        let control_points = vec![
            Point2d::new(1.5, -2.5),
            Point2d::new(3.5, 4.5),
            Point2d::new(7.0, 0.25),
        ];
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        s.add_entity(
            sp,
            EntityState::spline_bspline(2, control_points, knots, false),
        );
        let updates = s.get_entity_updates();
        let update = updates.get(&sp).expect("spline update missing");
        match update {
            EntityUpdate::Parameters(params) => {
                assert_eq!(params.len(), 6);
                assert!(approx_eq(params[0], 1.5, 1e-12));
                assert!(approx_eq(params[1], -2.5, 1e-12));
                assert!(approx_eq(params[2], 3.5, 1e-12));
                assert!(approx_eq(params[3], 4.5, 1e-12));
                assert!(approx_eq(params[4], 7.0, 1e-12));
                assert!(approx_eq(params[5], 0.25, 1e-12));
            }
            other => panic!("expected Parameters update, got {:?}", other),
        }
    }

    // PointOnCurve · NURBS (slice C-4-a-2). The dispatch lives in
    // `evaluate_point_on_curve`'s Spline arm: `is_spline_rational`
    // routes through `get_nurbs_curve2d` + `NurbsCurve2d::{closest_point,
    // tangent}` (native rational, not the lossy `to_bspline` route).
    // Tests use a quadratic NURBS quarter-arc — the rational weighting
    // is essential to keep the arc on the exact circle, which is what
    // distinguishes the rational path from the B-Spline path that
    // would project weights away.

    /// Build a quadratic NURBS quarter-arc state on the unit circle,
    /// centered at the origin, sweeping from `(1, 0)` to `(0, 1)`.
    /// Control points + weights are the standard one-segment NURBS arc
    /// construction (Piegl–Tiller §7.5): three control points with
    /// the corner point lifted to `(1, 1)` and middle weight `cos(45°)
    /// = √2/2`. The B-Spline projection of this curve (control points
    /// scaled by weights) is a parabola through `(1,0)`–`(√2/2, √2/2)`
    /// –`(0,1)`, which is NOT on the unit circle — the test fixture
    /// thereby separates the two code paths.
    fn sample_nurbs_quarter_arc_state() -> EntityState {
        let control_points = vec![
            Point2d::new(1.0, 0.0),
            Point2d::new(1.0, 1.0),
            Point2d::new(0.0, 1.0),
        ];
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let weights = vec![1.0, w, 1.0];
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        EntityState::spline_nurbs(2, control_points, weights, knots, false)
    }

    #[test]
    fn point_on_nurbs_zero_error_when_on_curve() {
        // The midpoint of the quarter arc sits at (√2/2, √2/2) on the
        // unit circle. A B-Spline using the same control points would
        // pass through (0.5, 0.5) at u = 0.5 (Bézier midpoint of an
        // (1,0)/(1,1)/(0,1) polygon), so getting near-zero residual at
        // (√2/2, √2/2) proves the rational dispatch fired.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        let half_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        s.add_entity(
            p,
            EntityState::point(Point2d::new(half_sqrt2, half_sqrt2), false),
        );
        s.add_entity(sp, sample_nurbs_quarter_arc_state());
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, sp]);
        // closest_point's Newton refinement converges to a tight
        // residual on the arc.
        assert!(
            errs[0].abs() < 1e-6,
            "NURBS residual should be ~0 on the arc, got {}",
            errs[0]
        );
    }

    #[test]
    fn point_on_nurbs_nonzero_error_when_off_curve() {
        // (5, 5) is far outside the unit quarter arc — should produce
        // a large signed residual regardless of sign.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        s.add_entity(p, EntityState::point(Point2d::new(5.0, 5.0), false));
        s.add_entity(sp, sample_nurbs_quarter_arc_state());
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[p, sp]);
        assert!(
            errs[0].abs() > 1.0,
            "expected large off-curve NURBS residual, got {}",
            errs[0]
        );
    }

    #[test]
    fn nurbs_dispatch_distinct_from_bspline() {
        // Same control points, but one carries NURBS weights and the
        // other does not. At the midpoint (√2/2, √2/2) — on the
        // rational arc, not on the B-Spline parabola — the residuals
        // must differ in magnitude. This pins the dispatch: a regression
        // that routes NURBS through `to_bspline()` would make both
        // residuals match.
        let control_points = vec![
            Point2d::new(1.0, 0.0),
            Point2d::new(1.0, 1.0),
            Point2d::new(0.0, 1.0),
        ];
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let half_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        let probe = Point2d::new(half_sqrt2, half_sqrt2);

        let mut s_bspline = ConstraintSolver::new();
        let pb = point_ref();
        let spb = spline_ref();
        s_bspline.add_entity(pb, EntityState::point(probe, false));
        s_bspline.add_entity(
            spb,
            EntityState::spline_bspline(2, control_points.clone(), knots.clone(), false),
        );
        let bs_err = s_bspline
            .evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[pb, spb])[0];

        let mut s_nurbs = ConstraintSolver::new();
        let pn = point_ref();
        let spn = spline_ref();
        s_nurbs.add_entity(pn, EntityState::point(probe, false));
        s_nurbs.add_entity(spn, sample_nurbs_quarter_arc_state());
        let nb_err = s_nurbs
            .evaluate_geometric_constraint(&GeometricConstraint::PointOnCurve, &[pn, spn])[0];

        // NURBS arc passes through the probe → ~0; B-Spline parabola
        // does not → ≥ 0.1. Magnitudes must differ enough that the
        // dispatch is unambiguous.
        assert!(
            (bs_err.abs() - nb_err.abs()).abs() > 0.05,
            "rational vs non-rational residual collapsed: bs={}, nb={}",
            bs_err,
            nb_err,
        );
    }

    #[test]
    fn spline_nurbs_dof_equals_two_per_control_point() {
        // Weights are pinned in metadata — DOF count matches the
        // B-Spline of equal control-point count. Three CPs × 2 free
        // coords = 6 DOFs.
        let s = ConstraintSolver::new();
        let sp = spline_ref();
        s.add_entity(sp, sample_nurbs_quarter_arc_state());
        assert_eq!(s.count_degrees_of_freedom(), 6);
    }

    #[test]
    fn spline_nurbs_fixed_flag_pins_all_control_points() {
        // Symmetric with the B-Spline case — `fixed_control_points =
        // true` zeroes every solver DOF; weights are already pinned
        // unconditionally.
        let s = ConstraintSolver::new();
        let sp = spline_ref();
        let control_points = vec![
            Point2d::new(1.0, 0.0),
            Point2d::new(1.0, 1.0),
            Point2d::new(0.0, 1.0),
        ];
        let weights = vec![1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0];
        let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        s.add_entity(
            sp,
            EntityState::spline_nurbs(2, control_points, weights, knots, true),
        );
        assert_eq!(s.count_degrees_of_freedom(), 0);
    }

    #[test]
    fn collinear_three_points_zero_for_aligned() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let c = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 1.0), false));
        s.add_entity(c, EntityState::point(Point2d::new(2.0, 2.0), false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Collinear, &[a, b, c]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
    }

    #[test]
    fn collinear_three_points_nonzero_for_offset() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let c = point_ref();
        s.add_entity(a, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), false));
        s.add_entity(c, EntityState::point(Point2d::new(2.0, 1.0), false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Collinear, &[a, b, c]);
        assert!(errs[0].abs() > 0.5);
    }

    #[test]
    fn midpoint_constraint_zero_when_at_midpoint() {
        // Line goes from (0,0) along +x; get_line_end uses scale of 100,
        // so endpoint is (100,0); midpoint is (50, 0).
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let l = line_ref();
        s.add_entity(p, EntityState::point(Point2d::new(50.0, 0.0), false));
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Midpoint, &[p, l]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
        assert!(approx_eq(errs[1], 0.0, 1e-12));
    }

    #[test]
    fn symmetric_zero_when_reflected_correctly() {
        // Axis line: through origin along +x. Reflection of (1, 1) across
        // x-axis is (1, -1).
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let axis = line_ref();
        s.add_entity(a, EntityState::point(Point2d::new(1.0, 1.0), false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, -1.0), false));
        s.add_entity(
            axis,
            EntityState::line(Point2d::ORIGIN, Vector2d::UNIT_X, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Symmetric, &[a, b, axis]);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
        assert!(approx_eq(errs[1], 0.0, 1e-12));
    }

    #[test]
    fn coincident_wrong_arity_refuses() {
        // REVERSED: this test used to pin `vec![0.0, 0.0]` — the
        // arity fallback that read as "satisfied" while
        // `degrees_of_freedom_removed` still debited 2 DOF. A
        // coincidence over one entity is not a coincidence; it is a
        // shape with no equation, and it now refuses.
        let s = ConstraintSolver::new();
        let p = point_ref();
        // Only one entity passed
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[p]);
        assert_eq!(
            errs,
            vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2],
            "an arity with no equation refuses across its row budget"
        );
    }

    #[test]
    fn parallel_missing_entity_refuses() {
        // REVERSED, and this is the exact sentence the fix deleted:
        // "the solver returns Vector2d::UNIT_X for missing line
        // directions, so both directions match, cross product = 0".
        // Two directions that were never measured are not parallel.
        let s = ConstraintSolver::new();
        let l1 = line_ref();
        let l2 = line_ref();
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Parallel, &[l1, l2]);
        assert!(approx_eq(errs[0], UNSUPPORTED_CONSTRAINT_RESIDUAL, 1e-12));
    }

    // ─────────────── D. Dimensional-constraint evaluators ─────────────

    #[test]
    fn distance_error_is_actual_minus_target() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), false));
        let errs =
            s.evaluate_dimensional_constraint(&DimensionalConstraint::Distance(2.0), &[a, b]);
        // Pythagorean distance is 5, target is 2 → error = 3
        assert!(approx_eq(errs[0], 3.0, 1e-12));
    }

    #[test]
    fn radius_error_is_actual_minus_target() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(c, EntityState::circle(Point2d::ORIGIN, 5.0, false, false));
        let errs = s.evaluate_dimensional_constraint(&DimensionalConstraint::Radius(3.0), &[c]);
        assert!(approx_eq(errs[0], 2.0, 1e-12));
    }

    #[test]
    fn x_coordinate_error_is_pos_minus_target() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(1.5, 0.0), false));
        let errs =
            s.evaluate_dimensional_constraint(&DimensionalConstraint::XCoordinate(1.0), &[p]);
        assert!(approx_eq(errs[0], 0.5, 1e-12));
    }

    #[test]
    fn y_coordinate_error_is_pos_minus_target() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(0.0, -2.3), false));
        let errs =
            s.evaluate_dimensional_constraint(&DimensionalConstraint::YCoordinate(0.0), &[p]);
        assert!(approx_eq(errs[0], -2.3, 1e-12));
    }

    #[test]
    fn distance_missing_entity_refuses() {
        // REVERSED: an unmeasurable distance used to read as EXACTLY
        // the target (residual 0.0). A dimension nobody could measure
        // is refused, never reported met.
        let s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let errs =
            s.evaluate_dimensional_constraint(&DimensionalConstraint::Distance(5.0), &[a, b]);
        assert_eq!(errs, vec![UNSUPPORTED_CONSTRAINT_RESIDUAL]);
    }

    #[test]
    fn radius_for_non_circle_entity_refuses() {
        // REVERSED: a point has no radius, and "no radius" used to
        // read as "the radius is exactly the target".
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::ORIGIN, false));
        let errs = s.evaluate_dimensional_constraint(&DimensionalConstraint::Radius(1.0), &[p]);
        assert_eq!(errs, vec![UNSUPPORTED_CONSTRAINT_RESIDUAL]);
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Radius(1.0),
            vec![p],
            ConstraintPriority::High,
        );
        assert_eq!(con.degrees_of_freedom_removed(), 0);
    }

    // ───────────────── E. Jacobian / numerical differentiation ────────

    #[test]
    fn jacobian_dimensions_match_system_size() {
        // 1 free point (DOF=2) + 1 distance constraint (1 row).
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, true));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 1.0), false));
        s.set_constraints(vec![distance(a, b, 1.0)]);
        let j = s.compute_jacobian();
        assert_eq!(j.len(), 1, "rows = number of error components");
        assert_eq!(j[0].len(), 2, "cols = number of free parameters");
    }

    #[test]
    fn jacobian_skips_fixed_parameters() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        // Point is fully fixed → 0 free params.
        s.add_entity(p, EntityState::point(Point2d::new(1.0, 2.0), true));
        s.set_constraints(vec![Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![p],
            ConstraintPriority::High,
        )]);
        let j = s.compute_jacobian();
        assert_eq!(j[0].len(), 0);
    }

    #[test]
    fn jacobian_restores_perturbed_parameters() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, true));
        s.add_entity(b, EntityState::point(Point2d::new(2.0, 3.0), false));
        s.set_constraints(vec![distance(a, b, 1.0)]);
        let _ = s.compute_jacobian();
        let entry = s.entity_state.get(&b).expect("b present");
        assert!(approx_eq(entry.parameters[0], 2.0, 1e-12));
        assert!(approx_eq(entry.parameters[1], 3.0, 1e-12));
    }

    #[test]
    fn jacobian_numerical_derivative_matches_distance() {
        // For points A=(0,0) fixed and B=(1,0) free, distance constraint
        // d(A,B)=t. ∂error/∂Bx = 1, ∂error/∂By = 0 at this configuration.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, true));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), false));
        s.set_constraints(vec![distance(a, b, 0.5)]);
        let j = s.compute_jacobian();
        assert!(approx_eq(j[0][0], 1.0, 1e-5));
        assert!(approx_eq(j[0][1], 0.0, 1e-5));
    }

    #[test]
    fn constraint_error_count_matches_evaluator_output() {
        let s = ConstraintSolver::new();
        let coinc = coincident(point_ref(), point_ref());
        let dist = distance(point_ref(), point_ref(), 1.0);
        assert_eq!(s.constraint_error_count(&coinc), 2);
        assert_eq!(s.constraint_error_count(&dist), 1);
    }

    // ───────────────── E.5 Diagnose: redundancy & conflicts ───────────

    #[test]
    fn jacobian_row_owners_maps_each_row_to_its_constraint() {
        // Coincident contributes 2 rows; Distance contributes 1. The
        // first two entries of the owner map should equal the first
        // constraint's id; the third entry should equal the second's.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), false));
        let c1 = coincident(a, b);
        let c2 = distance(a, b, 1.0);
        let id1 = c1.id;
        let id2 = c2.id;
        s.set_constraints(vec![c1, c2]);
        let owners = s.jacobian_row_owners();
        assert_eq!(owners.len(), 3);
        assert_eq!(owners[0], id1);
        assert_eq!(owners[1], id1);
        assert_eq!(owners[2], id2);
    }

    /// A rank scan and its consumer can straddle a `solve()`, and
    /// `solve()` sorts `self.constraints` by priority IN PLACE. If
    /// `diagnose_from` re-derives the row owners afterwards, it pairs
    /// `row_independent[i]` with whatever constraint occupies row `i`
    /// in the NEW order.
    ///
    /// Uniform-priority sketches survive that (the sort is stable, so
    /// nothing moves), which is why it hides. Here the priorities are
    /// mixed and the row counts differ:
    ///
    ///   scan order  [B(High, 1 row), C(High, 1 row), D(Required, 2 rows)]
    ///               rows: B=0, C=1, D=2,3  -- row 1 (C) is dependent
    ///   after solve [D(Required, 2 rows), B(High), C(High)]
    ///               rows: D=0,1, B=2, C=3  -- row 1 is now D's SECOND
    ///
    /// D's first row is independent, so D is not flagged; B and C now
    /// read independent rows. The duplicate vanishes from the report
    /// entirely and the certificate says the sketch has no redundancy.
    #[test]
    fn diagnose_pairs_independence_with_the_row_order_the_scan_saw() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let q = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(1.0, 1.0), false));
        s.add_entity(q, EntityState::point(Point2d::new(2.0, 2.0), false));

        let b = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![p],
            ConstraintPriority::High,
        );
        let c = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![p],
            ConstraintPriority::High,
        );
        let d = Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![p, q],
            ConstraintPriority::Required,
        );
        let (b_id, c_id, d_id) = (b.id, c.id, d.id);
        // Set the scan order explicitly -- `set_constraints` keeps it.
        s.set_constraints(vec![b, c, d]);

        let owners = s.jacobian_row_owners();
        assert_eq!(
            owners,
            vec![b_id, c_id, d_id, d_id],
            "scan-order row layout: B, C, then Coincident's two rows"
        );

        let profile = s.rank_profile();
        assert!(
            profile.has_dependent_rows(),
            "the duplicate XCoordinate makes row 1 dependent"
        );

        // The caller solves between the scan and the classification --
        // exactly what `analyze_dofs` and `certify_sketch` both do.
        let _ = s.solve();
        assert_eq!(
            s.jacobian_row_owners(),
            vec![d_id, d_id, b_id, c_id],
            "solve() re-sorted by priority: Required first"
        );

        let diagnosis = s.diagnose_from(&profile);
        assert!(
            diagnosis.conflicts.is_empty(),
            "the three constraints are consistent: {:?}",
            diagnosis.conflicts
        );
        assert_eq!(
            diagnosis.redundant,
            vec![c_id],
            concat!(
                "the second XCoordinate is the redundant one; pairing the ",
                "scan's flags against the POST-solve owner map loses it: {:?}"
            ),
            diagnosis
        );
    }

    // ── One definition of "free parameter" ────────────────────────

    /// Every `EntityState` constructor must produce a parameter vector
    /// and a fixed-mask of the SAME length. They are written as two
    /// parallel literals, so nothing but this test stops them drifting
    /// apart in a future constructor.
    #[test]
    fn every_entity_state_constructor_pairs_each_parameter_with_a_mask_entry() {
        let states: Vec<(&str, EntityState)> = vec![
            ("point", EntityState::point(Point2d::new(1.0, 2.0), false)),
            (
                "line",
                EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
            ),
            (
                "segment_between",
                EntityState::segment_between(point_ref(), point_ref()),
            ),
            (
                "arc_between",
                EntityState::arc_between(point_ref(), point_ref(), 0.5),
            ),
            (
                "arc_centered",
                EntityState::arc_centered(point_ref(), 5.0, 0.0, 1.0),
            ),
            (
                "circle_centered",
                EntityState::circle_centered(point_ref(), 5.0),
            ),
            (
                "circle",
                EntityState::circle(Point2d::ORIGIN, 5.0, false, false),
            ),
            (
                "arc",
                EntityState::arc(Point2d::ORIGIN, 5.0, 0.0, 1.0, true, false, false),
            ),
        ];
        for (name, state) in states {
            assert_eq!(
                state.parameters.len(),
                state.fixed_mask.len(),
                "{name}: one mask entry per parameter"
            );
        }
    }

    /// The Jacobian's columns, the Newton delta's entries and the DOF
    /// count are all indexed by position within ONE set: the state's
    /// free parameters. If the three sites enumerate that set
    /// separately, a state whose `fixed_mask` outruns its `parameters`
    /// makes them disagree -- the Jacobian drops a column while the
    /// delta walk keeps counting, and every parameter after it takes
    /// its neighbour's update. The counts must agree even on a
    /// malformed state, because agreeing is what keeps the two layouts
    /// describing each other.
    #[test]
    fn a_malformed_state_cannot_skew_the_parameter_layouts() {
        let mut malformed = EntityState::point(Point2d::new(3.0, 4.0), false);
        // Two mask entries, one parameter.
        malformed.parameters.pop();
        assert_eq!(malformed.parameters.len(), 1);
        assert_eq!(malformed.fixed_mask.len(), 2);
        assert_eq!(
            malformed.free_param_count(),
            1,
            "a mask entry with no parameter is not a free parameter"
        );

        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let q = point_ref();
        s.add_entity(p, malformed);
        s.add_entity(q, EntityState::point(Point2d::new(1.0, 1.0), false));
        s.set_constraints(vec![distance(p, q, 2.0)]);

        let columns = s.compute_jacobian().first().map(|r| r.len()).unwrap_or(0);
        assert_eq!(
            columns,
            s.count_degrees_of_freedom(),
            concat!(
                "the Jacobian must allocate exactly one column per counted ",
                "free parameter, or the Newton delta indexes the wrong ones"
            )
        );
        assert_eq!(columns, 3, "1 usable parameter on p + 2 on q");
    }

    // ── Block-diagonal rank scan ────────────────────────────────────

    /// Three point pairs that share no entity and no constraint. The
    /// Jacobian is block-diagonal with three blocks, and the scan must
    /// run over three, not over one 6x12 matrix.
    fn three_disconnected_pairs() -> ConstraintSolver {
        let mut s = ConstraintSolver::new();
        let mut constraints = Vec::new();
        for k in 0..3 {
            let a = point_ref();
            let b = point_ref();
            let x = 100.0 * f64::from(k);
            s.add_entity(a, EntityState::point(Point2d::new(x, 0.0), false));
            s.add_entity(b, EntityState::point(Point2d::new(x + 3.0, 4.0), false));
            constraints.push(distance(a, b, 5.0));
            constraints.push(Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(x),
                vec![a],
                ConstraintPriority::Required,
            ));
        }
        s.set_constraints(constraints);
        s
    }

    #[test]
    fn rank_scan_runs_one_block_per_disconnected_component() {
        let s = three_disconnected_pairs();
        let d = s.diagnose();
        assert_eq!(
            d.jacobian_blocks, 3,
            "three disconnected pairs are three Jacobian blocks: {d:?}"
        );
        assert_eq!(d.jacobian_rows, 6, "3 x (Distance 1 + XCoordinate 1)");
        assert_eq!(d.jacobian_rank, 6, "every row is independent here");
        assert!(d.redundant.is_empty());
        assert!(d.conflicts.is_empty());
    }

    #[test]
    fn rank_scan_reports_one_block_for_a_connected_sketch() {
        // Mirror of the test above: one shared point couples both
        // constraints, so there is exactly one block. Without this the
        // block count could be "number of constraints" and still pass
        // the disconnected case.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), false));
        s.set_constraints(vec![
            distance(a, b, 5.0),
            Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(0.0),
                vec![a],
                ConstraintPriority::Required,
            ),
        ]);
        let d = s.diagnose();
        assert_eq!(
            d.jacobian_blocks, 1,
            "a shared point couples the constraints into one block: {d:?}"
        );
    }

    /// The blocked scan is an IDENTITY, not an approximation: rows of
    /// different components have exactly-zero entries in each other's
    /// columns, so orthogonalising across blocks subtracts exactly
    /// nothing. Assert it bit for bit -- same per-row independence
    /// flags, same rank -- against the whole-matrix scan the blocked
    /// one replaced.
    #[test]
    fn blocked_scan_is_bitwise_identical_to_the_whole_matrix_scan() {
        let fixtures: Vec<(&str, ConstraintSolver)> = vec![
            ("three disconnected pairs", three_disconnected_pairs()),
            ("duplicate x", {
                let mut s = ConstraintSolver::new();
                let p = point_ref();
                s.add_entity(p, EntityState::point(Point2d::ORIGIN, false));
                s.set_constraints(vec![
                    Constraint::new_dimensional(
                        DimensionalConstraint::XCoordinate(0.0),
                        vec![p],
                        ConstraintPriority::Required,
                    ),
                    Constraint::new_dimensional(
                        DimensionalConstraint::XCoordinate(0.0),
                        vec![p],
                        ConstraintPriority::Required,
                    ),
                ]);
                s
            }),
            ("contradictory x", {
                let mut s = ConstraintSolver::new();
                let p = point_ref();
                s.add_entity(p, EntityState::point(Point2d::ORIGIN, false));
                s.set_constraints(vec![
                    Constraint::new_dimensional(
                        DimensionalConstraint::XCoordinate(5.0),
                        vec![p],
                        ConstraintPriority::Required,
                    ),
                    Constraint::new_dimensional(
                        DimensionalConstraint::XCoordinate(7.0),
                        vec![p],
                        ConstraintPriority::Required,
                    ),
                ]);
                s
            }),
            ("coincident pair", {
                let mut s = ConstraintSolver::new();
                let a = point_ref();
                let b = point_ref();
                s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
                s.add_entity(b, EntityState::point(Point2d::new(1.0, 2.0), false));
                s.set_constraints(vec![coincident(a, b), distance(a, b, 0.0)]);
                s
            }),
        ];

        for (name, solver) in fixtures {
            let (jacobian, column_owner) = solver.jacobian_with_columns();
            let n_cols = jacobian.first().map(|r| r.len()).unwrap_or(0);
            let rows = jacobian.len();
            let scopes = solver
                .differentiation_scopes()
                .expect("every fixture evaluator matches its declared row count");
            let blocks = solver.structural_blocks(&scopes, &column_owner, rows);
            assert!(
                !blocks.is_empty(),
                "{name}: at least one block for a non-empty system"
            );
            let owners = solver.jacobian_row_owners();
            let blocked = scan_blocks(&jacobian, n_cols, &blocks, &owners);
            let whole = scan_blocks(
                &jacobian,
                n_cols,
                &[ConstraintSolver::whole_matrix_block(rows, n_cols)],
                &owners,
            );
            assert_eq!(
                blocked.row_independent, whole.row_independent,
                "{name}: blocking must not change ANY row's verdict"
            );
            assert_eq!(
                blocked.rank, whole.rank,
                "{name}: blocking must not change the rank"
            );
            // The proof obligation the equivalence rests on: every row
            // is exactly 0.0 outside its own block's columns.
            for block in &blocks {
                let own: std::collections::HashSet<usize> = block.cols.iter().copied().collect();
                for &i in &block.rows {
                    let row = jacobian.get(i).expect("row in range");
                    for (j, v) in row.iter().enumerate() {
                        if !own.contains(&j) {
                            assert_eq!(
                                *v, 0.0,
                                "{name}: row {i} must be exactly zero in foreign column {j}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rank_scan_reports_a_dependent_row_by_row_count_not_dof_count() {
        // `has_dependent_rows` must compare rank to ROWS. A point with
        // two XCoordinate constraints has 2 rows, rank 1 and 2 free
        // DOFs: comparing rank to free DOFs would also say "dependent"
        // here, but it says "dependent" for every under-constrained
        // sketch too -- and those have nothing to classify.
        let mut under = ConstraintSolver::new();
        let p = point_ref();
        under.add_entity(p, EntityState::point(Point2d::ORIGIN, false));
        under.set_constraints(vec![Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(0.0),
            vec![p],
            ConstraintPriority::Required,
        )]);
        let scan = under.rank_scan();
        assert_eq!(scan.rows, 1);
        assert_eq!(scan.rank, 1);
        assert!(
            !scan.has_dependent_rows(),
            "one independent row over two free DOFs has nothing to classify"
        );

        let mut duplicate = ConstraintSolver::new();
        let q = point_ref();
        duplicate.add_entity(q, EntityState::point(Point2d::ORIGIN, false));
        duplicate.set_constraints(vec![
            Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(0.0),
                vec![q],
                ConstraintPriority::Required,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(0.0),
                vec![q],
                ConstraintPriority::Required,
            ),
        ]);
        let scan = duplicate.rank_scan();
        assert_eq!(scan.rows, 2);
        assert_eq!(scan.rank, 1);
        assert!(scan.has_dependent_rows(), "the second row is dependent");
    }

    #[test]
    fn diagnose_empty_solver_returns_default() {
        let s = ConstraintSolver::new();
        let d = s.diagnose();
        assert!(d.redundant.is_empty());
        assert!(d.conflicts.is_empty());
        assert_eq!(d.jacobian_rank, 0);
        assert_eq!(d.jacobian_rows, 0);
    }

    #[test]
    fn diagnose_marks_no_constraint_redundant_when_all_independent() {
        // Free point + XCoordinate + YCoordinate: 2 rows, full rank 2,
        // no constraint is dependent.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(3.0, 4.0), false));
        let cx = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::Required,
        );
        let cy = Constraint::new_dimensional(
            DimensionalConstraint::YCoordinate(4.0),
            vec![p],
            ConstraintPriority::Required,
        );
        s.set_constraints(vec![cx, cy]);
        let d = s.diagnose();
        assert!(d.redundant.is_empty(), "expected no redundant: {:?}", d);
        assert!(d.conflicts.is_empty(), "expected no conflicts: {:?}", d);
        assert_eq!(d.jacobian_rank, 2);
        assert_eq!(d.jacobian_rows, 2);
    }

    #[test]
    fn diagnose_classifies_duplicate_x_constraint_as_redundant() {
        // Two XCoordinate(3.0) on the same point: identical Jacobian
        // rows AND identical RHS, residual zero → redundant.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(3.0, 4.0), false));
        let cx_first = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::Required,
        );
        let cx_dup = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::Required,
        );
        let dup_id = cx_dup.id;
        s.set_constraints(vec![cx_first, cx_dup]);
        let d = s.diagnose();
        assert_eq!(d.redundant, vec![dup_id]);
        assert!(d.conflicts.is_empty());
        assert_eq!(d.jacobian_rank, 1);
        assert_eq!(d.jacobian_rows, 2);
    }

    #[test]
    fn diagnose_classifies_contradictory_x_constraint_as_conflict() {
        // Two XCoordinate constraints with different targets:
        // identical Jacobian rows but inconsistent RHS. The point's
        // current position satisfies the first but not the second
        // (or vice-versa) → second row dependent + non-zero residual
        // → conflict.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(3.0, 4.0), false));
        let cx_first = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::Required,
        );
        let cx_conflict = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(7.0),
            vec![p],
            ConstraintPriority::Required,
        );
        let conflict_id = cx_conflict.id;
        s.set_constraints(vec![cx_first, cx_conflict]);
        let d = s.diagnose();
        assert!(d.redundant.is_empty(), "got redundant: {:?}", d.redundant);
        assert_eq!(d.conflicts, vec![conflict_id]);
        assert_eq!(d.jacobian_rank, 1);
    }

    #[test]
    fn diagnose_preserves_essential_constraint_when_rank_full() {
        // 1 free point + Distance from a fixed origin + XCoordinate:
        // 2 rows on a 2-DOF system. Both independent at the current
        // configuration (Distance row has both x and y partials;
        // XCoordinate row has only x). No constraint is dependent.
        let mut s = ConstraintSolver::new();
        let origin = point_ref();
        let p = point_ref();
        s.add_entity(origin, EntityState::point(Point2d::ORIGIN, true));
        s.add_entity(p, EntityState::point(Point2d::new(3.0, 4.0), false));
        let cd = distance(origin, p, 5.0);
        let cx = Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::Required,
        );
        s.set_constraints(vec![cd, cx]);
        let d = s.diagnose();
        assert!(d.redundant.is_empty());
        assert!(d.conflicts.is_empty());
        assert_eq!(d.jacobian_rank, 2);
    }

    // ─────────────────── F. Gaussian elimination ──────────────────────

    #[test]
    fn gauss_solves_identity() {
        let s = ConstraintSolver::new();
        let a = vec![
            vec![1.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0],
            vec![0.0, 0.0, 1.0],
        ];
        let b = vec![1.0, 2.0, 3.0];
        let x = s.gaussian_elimination(a, b).expect("ok");
        assert!(approx_eq(x[0], 1.0, 1e-12));
        assert!(approx_eq(x[1], 2.0, 1e-12));
        assert!(approx_eq(x[2], 3.0, 1e-12));
    }

    #[test]
    fn gauss_solves_2x2_simple() {
        let s = ConstraintSolver::new();
        // [[2,1],[1,2]] * [1,1]^T = [3,3]
        let a = vec![vec![2.0, 1.0], vec![1.0, 2.0]];
        let b = vec![3.0, 3.0];
        let x = s.gaussian_elimination(a, b).expect("ok");
        assert!(approx_eq(x[0], 1.0, 1e-12));
        assert!(approx_eq(x[1], 1.0, 1e-12));
    }

    #[test]
    fn gauss_pivots_when_first_row_has_zero_diag() {
        let s = ConstraintSolver::new();
        // [[0,1],[1,0]] * [x,y]^T = [2,3] → x=3, y=2
        let a = vec![vec![0.0, 1.0], vec![1.0, 0.0]];
        let b = vec![2.0, 3.0];
        let x = s.gaussian_elimination(a, b).expect("ok");
        assert!(approx_eq(x[0], 3.0, 1e-12));
        assert!(approx_eq(x[1], 2.0, 1e-12));
    }

    #[test]
    fn gauss_singular_matrix_returns_err() {
        let s = ConstraintSolver::new();
        // Linearly dependent rows
        let a = vec![vec![1.0, 2.0], vec![2.0, 4.0]];
        let b = vec![3.0, 6.0];
        assert!(s.gaussian_elimination(a, b).is_err());
    }

    #[test]
    fn gauss_handles_3x3_with_pivoting() {
        let s = ConstraintSolver::new();
        // System: x+y+z=6, 2y+5z=-4, 2x+5y-z=27 → x=5, y=3, z=-2
        let a = vec![
            vec![1.0, 1.0, 1.0],
            vec![0.0, 2.0, 5.0],
            vec![2.0, 5.0, -1.0],
        ];
        let b = vec![6.0, -4.0, 27.0];
        let x = s.gaussian_elimination(a, b).expect("ok");
        assert!(approx_eq(x[0], 5.0, 1e-9));
        assert!(approx_eq(x[1], 3.0, 1e-9));
        assert!(approx_eq(x[2], -2.0, 1e-9));
    }

    #[test]
    fn linear_solver_handles_empty_system() {
        let s = ConstraintSolver::new();
        let j: Vec<Vec<f64>> = vec![vec![]];
        let errs: Vec<f64> = vec![];
        let result = s.solve_linear_system(&j, &errs).expect("ok");
        assert!(result.is_empty());
    }

    #[test]
    fn linear_solver_least_squares_underdetermined() {
        // 1 equation, 2 unknowns: J = [[1, 1]], errors = [2].
        // `J^T·J = [[1,1],[1,1]]` is singular, so plain Gaussian
        // elimination cannot solve it — but the linear solver now
        // falls back to Tikhonov regularisation `(J^T·J + λI)·dx
        // = -J^T·r`, which produces the well-defined minimum-norm
        // solution `dx = (-1, -1)`. This is exactly the desired
        // behaviour for under-constrained sketch updates: advance
        // the parameters by the smallest move that satisfies the
        // active constraint.
        let s = ConstraintSolver::new();
        let j = vec![vec![1.0, 1.0]];
        let errs = vec![2.0];
        let dx = s
            .solve_linear_system(&j, &errs)
            .expect("Tikhonov fallback solves singular normal equations");
        // λ is small (trace-scaled, 1e-8 here), so the minimum-norm
        // solution is reproduced to ~1e-8 absolute.
        assert!((dx[0] - (-1.0)).abs() < 1e-7, "dx[0] = {}", dx[0]);
        assert!((dx[1] - (-1.0)).abs() < 1e-7, "dx[1] = {}", dx[1]);
    }

    // ────────────────── G. apply_updates / damping ────────────────────

    #[test]
    fn apply_updates_with_default_damping_half() {
        let s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(10.0, 20.0), false));
        s.apply_updates(&[2.0, 4.0], 0.5);
        let entry = s.entity_state.get(&p).expect("present");
        assert!(approx_eq(entry.parameters[0], 11.0, 1e-12));
        assert!(approx_eq(entry.parameters[1], 22.0, 1e-12));
    }

    #[test]
    fn apply_updates_zero_damping_freezes_state() {
        let s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(7.0, 8.0), false));
        s.apply_updates(&[100.0, 200.0], 0.0);
        let entry = s.entity_state.get(&p).expect("present");
        assert_eq!(entry.parameters[0], 7.0);
        assert_eq!(entry.parameters[1], 8.0);
    }

    #[test]
    fn apply_updates_full_damping_takes_full_step() {
        let s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.apply_updates(&[3.0, 4.0], 1.0);
        let entry = s.entity_state.get(&p).expect("present");
        assert!(approx_eq(entry.parameters[0], 3.0, 1e-12));
        assert!(approx_eq(entry.parameters[1], 4.0, 1e-12));
    }

    #[test]
    fn apply_updates_skips_fixed_components() {
        // Line with point fixed and direction free.
        let s = ConstraintSolver::new();
        let l = line_ref();
        s.add_entity(
            l,
            EntityState::line(Point2d::new(1.0, 1.0), Vector2d::new(0.0, 0.0), true, false),
        );
        // 2 free params (dx, dy); apply [10, 20] with full damping.
        s.apply_updates(&[10.0, 20.0], 1.0);
        let entry = s.entity_state.get(&l).expect("present");
        assert_eq!(entry.parameters[0], 1.0); // point.x untouched
        assert_eq!(entry.parameters[1], 1.0); // point.y untouched
        assert!(approx_eq(entry.parameters[2], 10.0, 1e-12));
        assert!(approx_eq(entry.parameters[3], 20.0, 1e-12));
    }

    // ────────── G2. Column order (Task 48) ──────────

    /// Independent solvers built per column-order test.
    ///
    /// Every round mints fresh entity uuids, so a walk keyed on the
    /// uuid answers differently each time; a walk keyed on insertion
    /// answers identically. 24 rounds make an accidental agreement of
    /// a 6-entity permutation a `(1/720)^24` event.
    const COLUMN_ORDER_ROUNDS: usize = 24;

    /// Six free points, added in a fixed order, with the insertion
    /// order returned alongside the solver.
    ///
    /// Points only: every parameter is free and each contributes
    /// exactly two, so the expected column layout is the insertion
    /// order doubled and nothing about the fixture can hide a
    /// permutation.
    fn six_points_in_insertion_order() -> (ConstraintSolver, Vec<EntityRef>) {
        let s = ConstraintSolver::new();
        let mut inserted = Vec::new();
        for k in 0..6u32 {
            let p = point_ref();
            s.add_entity(
                p,
                EntityState::point(Point2d::new(f64::from(k), f64::from(k) * 2.0), false),
            );
            inserted.push(p);
        }
        (s, inserted)
    }

    #[test]
    fn the_jacobian_columns_are_enumerated_in_entity_insertion_order() {
        let mut divergent = 0usize;
        let mut answers: Vec<Vec<usize>> = Vec::new();
        for _ in 0..COLUMN_ORDER_ROUNDS {
            let (solver, inserted) = six_points_in_insertion_order();
            let (_, column_owner) = solver.jacobian_with_columns();
            // Each point owns two consecutive columns, so the expected
            // owner sequence is the insertion order with every entry
            // repeated once.
            let expected: Vec<EntityRef> = inserted.iter().flat_map(|e| [*e, *e]).collect();
            let got: Vec<usize> = column_owner
                .iter()
                .map(|e| {
                    inserted
                        .iter()
                        .position(|i| i == e)
                        .expect("every column owner is an inserted entity")
                })
                .collect();
            if column_owner != expected {
                divergent += 1;
            }
            answers.push(got);
        }
        assert_eq!(
            divergent, 0,
            concat!(
                "the Jacobian's COLUMNS must follow entity insertion order, not the ",
                "entity map's hash order over random uuids: the Gram-Schmidt ",
                "dependency test sums over columns, so a column permutation changes ",
                "the summation order and can flip a near-threshold rank verdict ",
                "between two processes. Expected [0,0,1,1,2,2,3,3,4,4,5,5] every ",
                "round; got {:?}"
            ),
            answers
        );
    }

    #[test]
    fn the_generic_displacement_is_drawn_from_the_sequence_not_the_uuid() {
        // Two entities with DIFFERENT uuids at the SAME insertion
        // position must draw the same generic point: that is what makes
        // the generic-position rank verdict reproducible for a sketch
        // rebuilt from scratch rather than only for a persisted one.
        let a = FreeParameter {
            entity: point_ref(),
            index: 0,
            value: 1.0,
            sequence: 7,
        };
        let b = FreeParameter {
            entity: point_ref(),
            index: 0,
            value: 1.0,
            sequence: 7,
        };
        assert_ne!(a.entity, b.entity, "the two fixtures must differ by uuid");
        assert_eq!(
            parameter_seed(&a),
            parameter_seed(&b),
            concat!(
                "the generic-position displacement must be a function of the entity's ",
                "INSERTION SEQUENCE. Keyed on the uuid it is reproducible only for a ",
                "persisted sketch, and `perturbed_rank_scan` runs on exactly the ",
                "sketches the certificate has something to diagnose"
            )
        );
        // Distinct positions must still draw independently, or the
        // displacement would be correlated across parameters and could
        // hide rank rather than reveal it.
        let c = FreeParameter { sequence: 8, ..a };
        assert_ne!(
            parameter_seed(&a),
            parameter_seed(&c),
            "two insertion positions must draw independent displacements"
        );
        // A state that never entered a solver has no sequence to key
        // on and falls back to the uuid, which keeps two such states
        // independent of each other.
        let u = FreeParameter {
            sequence: UNSEQUENCED_ENTITY_STATE,
            ..a
        };
        let v = FreeParameter {
            sequence: UNSEQUENCED_ENTITY_STATE,
            ..b
        };
        assert_ne!(
            parameter_seed(&u),
            parameter_seed(&v),
            "unsequenced states must not share a displacement"
        );
    }

    #[test]
    fn apply_updates_consumes_the_delta_in_the_jacobian_column_order() {
        let mut divergent = 0usize;
        let mut answers: Vec<Vec<f64>> = Vec::new();
        for _ in 0..COLUMN_ORDER_ROUNDS {
            let (solver, inserted) = six_points_in_insertion_order();
            // A distinct, position-revealing step per column: whatever
            // lands on a parameter names the column it came from.
            let delta: Vec<f64> = (1..=12).map(f64::from).collect();
            solver.apply_updates(&delta, 1.0);
            let mut got = Vec::new();
            for (k, e) in inserted.iter().enumerate() {
                let entry = solver.entity_state.get(e).expect("entity present");
                // Point k started at (k, 2k); the step it received is
                // the difference.
                got.push(entry.parameters[0] - k as f64);
                got.push(entry.parameters[1] - k as f64 * 2.0);
            }
            if got != delta {
                divergent += 1;
            }
            answers.push(got);
        }
        assert_eq!(
            divergent, 0,
            concat!(
                "the Newton delta must be consumed in the SAME order the Jacobian ",
                "laid its columns out -- entity insertion order. A delta walked in a ",
                "different order applies each entity's step to a neighbour's ",
                "parameter. Expected [1..12] every round; got {:?}"
            ),
            answers
        );
    }

    // ─────────────────── H. Violation reporting ───────────────────────

    #[test]
    fn violations_empty_when_constraints_satisfied() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::ORIGIN, false));
        s.set_constraints(vec![coincident(a, b)]);
        let v = s.get_violations();
        assert!(v.is_empty());
    }

    #[test]
    fn violations_populated_when_above_tolerance() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(3.0, 4.0), false));
        let c = coincident(a, b);
        let cid = c.id;
        s.set_constraints(vec![c]);
        let v = s.get_violations();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0, cid);
        assert!(approx_eq(v[0].1, 5.0, 1e-12)); // sqrt(3² + 4²)
    }

    #[test]
    fn violations_filtered_below_tolerance() {
        let mut s = ConstraintSolver::new();
        s.set_tolerance(10.0);
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), false));
        s.set_constraints(vec![coincident(a, b)]);
        let v = s.get_violations();
        assert!(v.is_empty());
    }

    // ────────────────── I. Robustness / edge cases ────────────────────

    #[test]
    fn get_entity_updates_returns_point_variant_for_point_ref() {
        let s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(3.0, 4.0), false));
        let updates = s.get_entity_updates();
        match updates.get(&p).expect("present") {
            EntityUpdate::Point(pt) => {
                assert_eq!(pt.x, 3.0);
                assert_eq!(pt.y, 4.0);
            }
            other => panic!("expected Point variant, got {:?}", other),
        }
    }

    #[test]
    fn get_entity_updates_returns_line_variant_for_line_ref() {
        let s = ConstraintSolver::new();
        let l = line_ref();
        s.add_entity(
            l,
            EntityState::line(
                Point2d::new(1.0, 2.0),
                Vector2d::new(3.0, 4.0),
                false,
                false,
            ),
        );
        let updates = s.get_entity_updates();
        match updates.get(&l).expect("present") {
            EntityUpdate::Line(pt, dir) => {
                assert_eq!(pt.x, 1.0);
                assert_eq!(pt.y, 2.0);
                assert_eq!(dir.x, 3.0);
                assert_eq!(dir.y, 4.0);
            }
            other => panic!("expected Line variant, got {:?}", other),
        }
    }

    #[test]
    fn get_entity_updates_returns_circle_variant_for_circle_ref() {
        let s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(5.0, 6.0), 2.5, false, false),
        );
        let updates = s.get_entity_updates();
        match updates.get(&c).expect("present") {
            EntityUpdate::Circle(center, r) => {
                assert_eq!(center.x, 5.0);
                assert_eq!(center.y, 6.0);
                assert_eq!(*r, 2.5);
            }
            other => panic!("expected Circle variant, got {:?}", other),
        }
    }

    #[test]
    fn dependency_graph_rebuilt_on_set_constraints() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        let c = point_ref();
        let first = coincident(a, b);
        let second = coincident(b, c);
        s.set_constraints(vec![first.clone()]);
        assert_eq!(s.dependency_graph.len(), 1);
        s.set_constraints(vec![second.clone()]);
        // Old entry is gone; new one is present.
        assert_eq!(s.dependency_graph.len(), 1);
        assert!(!s.dependency_graph.contains_key(&first.id));
        assert!(s.dependency_graph.contains_key(&second.id));
    }

    #[test]
    fn missing_point_in_coincident_refuses() {
        // REVERSED: `entities[0]` missing, so `get_point_position`
        // returns None and the `(None, _)` arm used to yield
        // `vec![0.0, 0.0]` — "these two points are in the same place"
        // about a point that is not in the solver at all.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 2.0), false));
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[a, b]);
        assert_eq!(errs, vec![UNSUPPORTED_CONSTRAINT_RESIDUAL; 2]);
    }

    #[test]
    fn solve_empty_returns_finite_solve_time() {
        let mut s = ConstraintSolver::new();
        let r = s.solve();
        assert!(r.solve_time_ms.is_finite());
        assert!(r.solve_time_ms >= 0.0);
    }

    #[test]
    fn count_constraint_dof_aggregates_priorities() {
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        // Coincident removes 2 DOF, distance removes 1 DOF → 3 total.
        s.set_constraints(vec![coincident(a, b), distance(a, b, 1.0)]);
        assert_eq!(s.count_constraint_dof(), 3);
    }

    #[test]
    fn x_coordinate_constraint_drives_solver_to_target() {
        // Single free point; one X-coordinate constraint (DOF=2 vs 1).
        // System is under-constrained; solver returns UnderConstrained
        // without iterating, regardless of input x.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(7.0, 0.0), false));
        s.set_constraints(vec![Constraint::new_dimensional(
            DimensionalConstraint::XCoordinate(3.0),
            vec![p],
            ConstraintPriority::High,
        )]);
        let r = s.solve();
        assert!(matches!(r.status, SolverStatus::UnderConstrained { .. }));
    }

    #[test]
    fn fully_constrained_xy_drives_point_to_target() {
        // 1 free point (2 DOF) + 2 dimensional constraints (X + Y).
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        s.add_entity(p, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.set_constraints(vec![
            Constraint::new_dimensional(
                DimensionalConstraint::XCoordinate(3.0),
                vec![p],
                ConstraintPriority::High,
            ),
            Constraint::new_dimensional(
                DimensionalConstraint::YCoordinate(4.0),
                vec![p],
                ConstraintPriority::High,
            ),
        ]);
        let r = s.solve();
        match r.status {
            SolverStatus::Converged { final_error, .. } => {
                assert!(final_error < 1e-8, "final_error = {}", final_error);
            }
            other => panic!("expected Converged, got {:?}", other),
        }
        // Verify the point landed at (3, 4).
        match r.entity_updates.get(&p).expect("update for p present") {
            EntityUpdate::Point(pt) => {
                assert!(approx_eq(pt.x, 3.0, 1e-6));
                assert!(approx_eq(pt.y, 4.0, 1e-6));
            }
            other => panic!("expected Point update, got {:?}", other),
        }
    }

    #[test]
    fn set_constraints_sorts_by_priority_during_solve() {
        // Required (0) < High (1). solve() sorts ascending so that
        // higher-priority (lower-valued) constraints are processed first.
        // Use two free points + two constraints sized so check_constraint_count
        // returns None (4 DOF == 4 DOF removed) and the sort actually runs.
        let mut s = ConstraintSolver::new();
        let a = point_ref();
        let b = point_ref();
        s.add_entity(a, EntityState::point(Point2d::ORIGIN, false));
        s.add_entity(b, EntityState::point(Point2d::new(1.0, 0.0), false));
        let high = Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![a, b],
            ConstraintPriority::High,
        );
        let required = Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![a, b],
            ConstraintPriority::Required,
        );
        s.set_constraints(vec![high, required]);
        let _ = s.solve();
        // After solve, constraints[0] should be Required.
        assert_eq!(s.constraints[0].priority, ConstraintPriority::Required);
        assert_eq!(s.constraints[1].priority, ConstraintPriority::High);
    }

    // EntityState constructors

    #[test]
    fn entity_state_point_layout() {
        let st = EntityState::point(Point2d::new(1.5, -2.5), false);
        assert_eq!(st.parameters, vec![1.5, -2.5]);
        assert_eq!(st.fixed_mask, vec![false, false]);
    }

    #[test]
    fn entity_state_point_fixed_layout() {
        let st = EntityState::point(Point2d::new(0.0, 0.0), true);
        assert_eq!(st.fixed_mask, vec![true, true]);
    }

    #[test]
    fn entity_state_line_layout() {
        let st = EntityState::line(Point2d::new(1.0, 2.0), Vector2d::new(3.0, 4.0), false, true);
        assert_eq!(st.parameters, vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(st.fixed_mask, vec![false, false, true, true]);
    }

    #[test]
    fn entity_state_circle_layout() {
        let st = EntityState::circle(Point2d::new(5.0, 6.0), 7.0, true, false);
        assert_eq!(st.parameters, vec![5.0, 6.0, 7.0]);
        assert_eq!(st.fixed_mask, vec![true, true, false]);
    }

    // ── C-2: Rectangle entity ─────────────────────────────────────

    #[test]
    fn entity_state_rectangle_layout() {
        // Parameter order is [center.x, center.y, width, height,
        // rotation] so that params[0..2] aligns with the generic
        // `get_point_position` dispatch (which reads slot 0/1 from
        // any entity it understands).
        let st = EntityState::rectangle(
            Point2d::new(1.0, 2.0),
            3.0,
            4.0,
            std::f64::consts::FRAC_PI_4,
            false,
            true,
            false,
            true,
        );
        assert_eq!(
            st.parameters,
            vec![1.0, 2.0, 3.0, 4.0, std::f64::consts::FRAC_PI_4]
        );
        // `center_fixed = false` flows into BOTH x and y slots.
        assert_eq!(st.fixed_mask, vec![false, false, true, false, true]);
    }

    #[test]
    fn entity_state_rectangle_fixed_center_pins_both_axes() {
        let st = EntityState::rectangle(
            Point2d::new(0.0, 0.0),
            1.0,
            1.0,
            0.0,
            true,
            false,
            false,
            false,
        );
        assert_eq!(st.fixed_mask, vec![true, true, false, false, false]);
    }

    #[test]
    fn equal_rectangles_error_is_width_and_height_diff() {
        // Equal(Rectangle, Rectangle) is a 2-residual constraint:
        // r0 = w1 - w2, r1 = h1 - h2. Rotation is independent.
        let mut s = ConstraintSolver::new();
        let r1 = rect_ref();
        let r2 = rect_ref();
        s.add_entity(
            r1,
            EntityState::rectangle(Point2d::ORIGIN, 5.0, 3.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(Point2d::ORIGIN, 2.0, 7.0, 0.0, false, false, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Equal, &[r1, r2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], 3.0, 1e-12));
        assert!(approx_eq(errs[1], -4.0, 1e-12));
    }

    #[test]
    fn coincident_rectangles_error_is_center_diff() {
        // get_point_position must read rectangle params[0..2] as
        // (center.x, center.y) so Coincident over two rectangles
        // measures center-to-center displacement.
        let mut s = ConstraintSolver::new();
        let r1 = rect_ref();
        let r2 = rect_ref();
        s.add_entity(
            r1,
            EntityState::rectangle(
                Point2d::new(1.0, 2.0),
                1.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(
                Point2d::new(4.0, -1.0),
                1.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[r1, r2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], 3.0, 1e-12));
    }

    #[test]
    fn concentric_rectangles_error_is_center_diff() {
        // get_circle_center treats Rectangle alongside Circle/Arc so
        // Concentric works between any pair of (Circle, Arc, Rectangle).
        let mut s = ConstraintSolver::new();
        let r1 = rect_ref();
        let r2 = rect_ref();
        s.add_entity(
            r1,
            EntityState::rectangle(
                Point2d::new(2.0, 5.0),
                1.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(
                Point2d::new(2.0, 5.0),
                4.0,
                7.0,
                1.0,
                false,
                false,
                false,
                false,
            ),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Concentric, &[r1, r2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
        assert!(approx_eq(errs[1], 0.0, 1e-12));
    }

    #[test]
    fn concentric_rectangle_with_circle_uses_centers() {
        let mut s = ConstraintSolver::new();
        let rect = rect_ref();
        let circ = circle_ref();
        s.add_entity(
            rect,
            EntityState::rectangle(
                Point2d::new(1.0, 1.0),
                2.0,
                2.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            circ,
            EntityState::circle(Point2d::new(4.0, 5.0), 1.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Concentric, &[rect, circ]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], -4.0, 1e-12));
    }

    #[test]
    fn get_entity_updates_returns_rectangle_variant_for_rect_ref() {
        let s = ConstraintSolver::new();
        let r = rect_ref();
        s.add_entity(
            r,
            EntityState::rectangle(
                Point2d::new(1.5, 2.5),
                3.5,
                4.5,
                std::f64::consts::FRAC_PI_3,
                false,
                false,
                false,
                false,
            ),
        );
        let updates = s.get_entity_updates();
        match updates.get(&r).expect("present") {
            EntityUpdate::Rectangle(center, w, h, rot) => {
                assert_eq!(center.x, 1.5);
                assert_eq!(center.y, 2.5);
                assert_eq!(*w, 3.5);
                assert_eq!(*h, 4.5);
                assert!(approx_eq(*rot, std::f64::consts::FRAC_PI_3, 1e-12));
            }
            other => panic!("expected Rectangle variant, got {:?}", other),
        }
    }

    #[test]
    fn constraint_error_count_equal_two_rectangles_is_two() {
        // The dimension of the residual for Equal depends on the
        // entity kinds it ranges over. For two rectangles the
        // residual is (Δw, Δh) → 2 rows; the Jacobian must size
        // itself accordingly or the solver will silently drop or
        // overcount rows.
        let mut s = ConstraintSolver::new();
        let r1 = rect_ref();
        let r2 = rect_ref();
        s.add_entity(
            r1,
            EntityState::rectangle(Point2d::ORIGIN, 1.0, 1.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(Point2d::ORIGIN, 2.0, 2.0, 0.0, false, false, false, false),
        );
        let c = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![r1, r2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&c), 2);
    }

    #[test]
    fn constraint_error_count_equal_two_circles_is_one() {
        // Sanity counter-check: Equal over two circles is a single
        // radius residual. The rectangle-specific branch must not
        // bleed into other kinds.
        let mut s = ConstraintSolver::new();
        let c1 = circle_ref();
        let c2 = circle_ref();
        s.add_entity(c1, EntityState::circle(Point2d::ORIGIN, 1.0, false, false));
        s.add_entity(c2, EntityState::circle(Point2d::ORIGIN, 2.0, false, false));
        let c = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![c1, c2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&c), 1);
    }

    // ── C-3: Ellipse entity ───────────────────────────────────────

    #[test]
    fn entity_state_ellipse_layout() {
        // Parameter order is [center.x, center.y, semi_major,
        // semi_minor, rotation] so that params[0..2] aligns with the
        // generic `get_point_position` dispatch (which reads slot 0/1
        // from any entity it understands).
        let st = EntityState::ellipse(
            Point2d::new(1.0, 2.0),
            5.0,
            3.0,
            std::f64::consts::FRAC_PI_6,
            false,
            true,
            false,
            true,
        );
        assert_eq!(
            st.parameters,
            vec![1.0, 2.0, 5.0, 3.0, std::f64::consts::FRAC_PI_6]
        );
        // `center_fixed = false` flows into BOTH x and y slots.
        assert_eq!(st.fixed_mask, vec![false, false, true, false, true]);
    }

    #[test]
    fn entity_state_ellipse_fixed_center_pins_both_axes() {
        let st = EntityState::ellipse(
            Point2d::new(0.0, 0.0),
            2.0,
            1.0,
            0.0,
            true,
            false,
            false,
            false,
        );
        assert_eq!(st.fixed_mask, vec![true, true, false, false, false]);
    }

    #[test]
    fn equal_ellipses_error_is_axes_diff() {
        // Equal(Ellipse, Ellipse) is a 2-residual constraint:
        // r0 = a1 - a2, r1 = b1 - b2. Rotation is independent — two
        // ellipses of identical shape but different orientation are
        // still "equal", matching the rectangle convention.
        let mut s = ConstraintSolver::new();
        let e1 = ellipse_ref();
        let e2 = ellipse_ref();
        s.add_entity(
            e1,
            EntityState::ellipse(Point2d::ORIGIN, 5.0, 3.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            e2,
            EntityState::ellipse(Point2d::ORIGIN, 2.0, 7.0, 0.0, false, false, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Equal, &[e1, e2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], 3.0, 1e-12));
        assert!(approx_eq(errs[1], -4.0, 1e-12));
    }

    #[test]
    fn coincident_ellipses_error_is_center_diff() {
        // get_point_position must read ellipse params[0..2] as
        // (center.x, center.y) so Coincident over two ellipses
        // measures center-to-center displacement.
        let mut s = ConstraintSolver::new();
        let e1 = ellipse_ref();
        let e2 = ellipse_ref();
        s.add_entity(
            e1,
            EntityState::ellipse(
                Point2d::new(1.0, 2.0),
                2.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            e2,
            EntityState::ellipse(
                Point2d::new(4.0, -1.0),
                2.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Coincident, &[e1, e2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], 3.0, 1e-12));
    }

    #[test]
    fn concentric_ellipses_error_is_center_diff() {
        // get_circle_center treats Ellipse alongside Circle/Arc/
        // Rectangle so Concentric works between any pair.
        let mut s = ConstraintSolver::new();
        let e1 = ellipse_ref();
        let e2 = ellipse_ref();
        s.add_entity(
            e1,
            EntityState::ellipse(
                Point2d::new(2.0, 5.0),
                2.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            e2,
            EntityState::ellipse(
                Point2d::new(2.0, 5.0),
                4.0,
                3.0,
                1.0,
                false,
                false,
                false,
                false,
            ),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Concentric, &[e1, e2]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], 0.0, 1e-12));
        assert!(approx_eq(errs[1], 0.0, 1e-12));
    }

    #[test]
    fn concentric_ellipse_with_circle_uses_centers() {
        // Mixed-kind Concentric: the centre dispatch unifies
        // Circle/Arc/Rectangle/Ellipse on params[0..2].
        let mut s = ConstraintSolver::new();
        let ell = ellipse_ref();
        let circ = circle_ref();
        s.add_entity(
            ell,
            EntityState::ellipse(
                Point2d::new(1.0, 1.0),
                2.0,
                1.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            circ,
            EntityState::circle(Point2d::new(4.0, 5.0), 1.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Concentric, &[ell, circ]);
        assert_eq!(errs.len(), 2);
        assert!(approx_eq(errs[0], -3.0, 1e-12));
        assert!(approx_eq(errs[1], -4.0, 1e-12));
    }

    #[test]
    fn get_entity_updates_returns_ellipse_variant_for_ellipse_ref() {
        let s = ConstraintSolver::new();
        let e = ellipse_ref();
        s.add_entity(
            e,
            EntityState::ellipse(
                Point2d::new(1.5, 2.5),
                4.5,
                3.5,
                std::f64::consts::FRAC_PI_3,
                false,
                false,
                false,
                false,
            ),
        );
        let updates = s.get_entity_updates();
        match updates.get(&e).expect("present") {
            EntityUpdate::Ellipse(center, a, b, rot) => {
                assert_eq!(center.x, 1.5);
                assert_eq!(center.y, 2.5);
                assert_eq!(*a, 4.5);
                assert_eq!(*b, 3.5);
                assert!(approx_eq(*rot, std::f64::consts::FRAC_PI_3, 1e-12));
            }
            other => panic!("expected Ellipse variant, got {:?}", other),
        }
    }

    #[test]
    fn constraint_error_count_equal_two_ellipses_is_two() {
        // The dimension of the residual for Equal depends on the
        // entity kinds it ranges over. For two ellipses the residual
        // is (Δa, Δb) → 2 rows; the Jacobian must size itself
        // accordingly or the solver will silently drop or overcount
        // rows.
        let mut s = ConstraintSolver::new();
        let e1 = ellipse_ref();
        let e2 = ellipse_ref();
        s.add_entity(
            e1,
            EntityState::ellipse(Point2d::ORIGIN, 2.0, 1.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            e2,
            EntityState::ellipse(Point2d::ORIGIN, 3.0, 2.0, 0.0, false, false, false, false),
        );
        let c = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![e1, e2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&c), 2);
    }

    #[test]
    fn solver_result_carries_status_constraint_type_arms() {
        // Just verifies all SolverStatus variants exist and are debug-printable.
        let _converged = SolverStatus::Converged {
            iterations: 1,
            final_error: 0.0,
        };
        let _not = SolverStatus::NotConverged {
            iterations: 99,
            final_error: 1.0,
        };
        let _over = SolverStatus::OverConstrained {
            conflicting_constraints: 1,
        };
        let _under = SolverStatus::UnderConstrained {
            degrees_of_freedom: 1,
        };
        let _unstable = SolverStatus::Unstable;
        let _ct = ConstraintType::Geometric(GeometricConstraint::Coincident);
    }

    // ─────── RED: a MISMATCHED constraint is refused, never satisfied ───────
    //
    // ~12 classic arms answered an arity or entity-kind mismatch with
    // `vec![0.0]` / `vec![0.0, 0.0]` — a residual indistinguishable from
    // "satisfied" — while `degrees_of_freedom_removed` still debited.
    // `Parallel` on two circles compared `UNIT_X` with `UNIT_X` (the
    // default `get_line_direction` handed back for anything without four
    // parameters) and read solved; `Coincident` against a spline pinned
    // the point to the spline's first CONTROL POINT; `Coincident` against
    // a derived segment pinned it to the ORIGIN. Each of these asserts
    // the three halves of a refusal together: the residual is the
    // irreducible `UNSUPPORTED_CONSTRAINT_RESIDUAL` in every budgeted
    // row, the row budget still matches (or `compute_jacobian` indexes
    // out of bounds), and the DOF debit is zero.

    /// Every row is the irreducible refusal residual, and the row count
    /// matches the budget `compute_jacobian` allocates from.
    fn assert_refused(s: &ConstraintSolver, c: &Constraint) {
        let rows = s.evaluate_constraint_error(c);
        assert_eq!(
            rows.len(),
            s.constraint_error_count(c),
            "refusal must fill the budgeted rows for {:?} on {:?}",
            c.constraint_type,
            c.entity_kind_names()
        );
        assert!(
            !rows.is_empty()
                && rows
                    .iter()
                    .all(|r| approx_eq(*r, UNSUPPORTED_CONSTRAINT_RESIDUAL, 1e-12)),
            "every row must REFUSE for {:?} on {:?}, got {rows:?}",
            c.constraint_type,
            c.entity_kind_names()
        );
        assert_eq!(
            c.degrees_of_freedom_removed(),
            0,
            "a refused constraint must debit no DOF for {:?} on {:?}",
            c.constraint_type,
            c.entity_kind_names()
        );
        assert!(
            c.validate_shape().is_err(),
            "the door must reject what the solver refuses: {:?} on {:?}",
            c.constraint_type,
            c.entity_kind_names()
        );
    }

    #[test]
    fn coincident_on_three_points_is_refused() {
        let mut s = ConstraintSolver::new();
        let (p1, p2, p3) = (point_ref(), point_ref(), point_ref());
        s.add_entity(p1, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(p2, EntityState::point(Point2d::new(4.0, 0.0), false));
        s.add_entity(p3, EntityState::point(Point2d::new(0.0, 7.0), false));
        // Coincident is a BINARY relation. A third entity is not "more
        // coincidence" — the evaluator has no equation for it, and the
        // old arity fallback returned (0, 0) while still debiting 2 DOF.
        let c = Constraint::new_geometric(
            GeometricConstraint::Coincident,
            vec![p1, p2, p3],
            ConstraintPriority::High,
        );
        assert_refused(&s, &c);
    }

    #[test]
    fn collinear_of_two_lines_is_refused() {
        let mut s = ConstraintSolver::new();
        let (l1, l2) = (line_ref(), line_ref());
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(
                Point2d::new(0.0, 3.0),
                Vector2d::new(0.0, 1.0),
                false,
                false,
            ),
        );
        // Collinear is defined over THREE positions. Two lines is neither
        // the right arity nor the right kind; the old arm returned 0.0
        // (satisfied) for a pair of perpendicular lines.
        let c = Constraint::new_geometric(
            GeometricConstraint::Collinear,
            vec![l1, l2],
            ConstraintPriority::High,
        );
        assert_refused(&s, &c);
    }

    #[test]
    fn coincident_point_spline_is_refused_not_first_control_point() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        // The point sits far from the spline's first control point
        // (0, 0). The old `get_point_position` read `parameters[0..2]`
        // off ANY entity, which for a spline is that control point — so
        // the constraint reported a violation it would then "solve" by
        // dragging the point onto a control point nobody named.
        s.add_entity(p, EntityState::point(Point2d::new(9.0, 9.0), false));
        s.add_entity(sp, sample_bspline_state());
        let c = coincident(p, sp);
        assert_refused(&s, &c);
        assert!(
            s.get_point_position(&sp).is_none(),
            "a spline has no point-like position; its first control point is not one"
        );
    }

    #[test]
    fn coincident_point_line_is_refused_not_pinned_to_origin() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let l = line_ref();
        let (a, b) = (point_ref(), point_ref());
        s.add_entity(a, EntityState::point(Point2d::new(1.0, 1.0), true));
        s.add_entity(b, EntityState::point(Point2d::new(5.0, 1.0), true));
        s.add_entity(p, EntityState::point(Point2d::new(9.0, 9.0), false));
        // A derived segment owns NO parameters, so the old accessor's
        // `Point2d::ORIGIN` fallback made "point coincident with line"
        // mean "point at the origin" — a fabricated position, then
        // reported satisfied once the point arrived there.
        s.add_entity(l, EntityState::segment_between(a, b));
        let c = coincident(p, l);
        assert_refused(&s, &c);
        assert!(
            s.get_point_position(&l).is_none(),
            "a line has no point-like position; the ORIGIN is not one"
        );
    }

    #[test]
    fn coincident_point_circle_means_centre_and_is_kept() {
        // The DECISION, pinned: a circle (like an arc, rectangle and
        // ellipse) HAS a defined position — its centre — and
        // `Coincident` against one means "at the centre". This is not an
        // accident of the parameter layout: `sketch_ops::pattern_anchor`
        // mints exactly this pairing to tie a pattern anchor to a legacy
        // circle's centre, and refusing it would break every pattern op
        // on a circle without a shared centre point.
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let c = circle_ref();
        s.add_entity(p, EntityState::point(Point2d::new(9.0, 9.0), false));
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(2.0, 3.0), 1.5, true, true),
        );
        let con = coincident(p, c);
        assert!(con.validate_shape().is_ok(), "point↔circle stays defined");
        assert_eq!(con.degrees_of_freedom_removed(), 2);
        let rows = s.evaluate_constraint_error(&con);
        assert_eq!(
            rows,
            vec![9.0 - 2.0, 9.0 - 3.0],
            "residual is to the CENTRE"
        );
        s.set_constraints(vec![con]);
        let _ = s.solve();
        let moved = s.get_point_position(&p).expect("point survives");
        assert!(
            approx_eq(moved.x, 2.0, 1e-6) && approx_eq(moved.y, 3.0, 1e-6),
            "the point lands on the circle's centre, got {moved:?}"
        );
    }

    #[test]
    fn coincident_of_two_rectangles_is_refused_naming_concentric() {
        // The narrowing that came with the centre semantic: a circle,
        // arc, rectangle and ellipse all HAVE a centre, but only a
        // point-plus-(point|circle|arc) reads as "these occupy the
        // same point". Two centre-bearing entities is `Concentric`
        // said badly - and for a rectangle/ellipse pair it is not even
        // that. The refusal has to SAY so, or the caller just sees a
        // door that will not open.
        let mut s = ConstraintSolver::new();
        let (r1, r2) = (rect_ref(), rect_ref());
        s.add_entity(
            r1,
            EntityState::rectangle(Point2d::ORIGIN, 4.0, 2.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(
                Point2d::new(9.0, 9.0),
                6.0,
                5.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let con = coincident(r1, r2);
        assert_refused(&s, &con);
        let msg = con
            .validate_shape()
            .expect_err("two rectangles are not a coincidence")
            .to_string();
        assert!(
            msg.contains("Concentric"),
            "the refusal names the constraint the caller wanted: {msg}"
        );
        assert!(
            msg.contains("PointOnCurve"),
            "and the other reading it could have meant: {msg}"
        );
        assert!(!msg.contains("  "), "no absorbed indentation: {msg}");
    }

    #[test]
    fn coincident_of_two_circles_is_refused_use_concentric() {
        let mut s = ConstraintSolver::new();
        let (c1, c2) = (circle_ref(), circle_ref());
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(5.0, 1.0), 3.0, false, false),
        );
        // Two circles CAN both report a centre, so this pairing used
        // to evaluate - as an undeclared `Concentric`. Refused, and
        // `Concentric` on the same pair still works.
        assert_refused(&s, &coincident(c1, c2));
        let concentric = Constraint::new_geometric(
            GeometricConstraint::Concentric,
            vec![c1, c2],
            ConstraintPriority::High,
        );
        assert!(concentric.validate_shape().is_ok());
        assert_eq!(s.evaluate_constraint_error(&concentric).len(), 2);
    }

    #[test]
    fn curvature_at_a_point_on_a_polyline_is_refused_at_the_door() {
        // THE DRIFT THIS TASK EXISTS TO CLOSE, found by the review of
        // the first cut: `is_curve()` includes POLYLINE (it is a real
        // `PointOnCurve` carrier), so the shape table blessed
        // `Curvature([polyline, point])` - while
        // `curvature_at_point_foot` has no polyline arm and can only
        // refuse. The door accepted, the DOF tally debited 1, the
        // evaluator refused: door, tally and solver disagreeing, which
        // is exactly the defect the gate was built to make impossible.
        // Both entity kinds are agent-reachable (`psketch_add_entity`
        // polyline + `psketch_constrain`).
        let mut s = ConstraintSolver::new();
        let pl = polyline_ref();
        let p = point_ref();
        s.add_entity(
            pl,
            EntityState::polyline(
                vec![
                    Point2d::new(0.0, 0.0),
                    Point2d::new(1.0, 0.0),
                    Point2d::new(1.0, 1.0),
                ],
                false,
                false,
            ),
        );
        s.add_entity(p, EntityState::point(Point2d::new(0.5, 0.5), false));
        let con = Constraint::new_dimensional(
            DimensionalConstraint::Curvature(0.5),
            vec![pl, p],
            ConstraintPriority::High,
        );
        assert_refused(&s, &con);
        // The carriers that DO have a curvature frame still pass.
        for carrier in [spline_ref(), circle_ref(), arc_ref(), line_ref()] {
            let ok = Constraint::new_dimensional(
                DimensionalConstraint::Curvature(0.5),
                vec![carrier, p],
                ConstraintPriority::High,
            );
            assert!(
                ok.validate_shape().is_ok(),
                "{:?} carries a curvature frame and must stay defined",
                carrier.kind_name()
            );
        }
        // Same narrowing for the continuity kinds, whose join frame is
        // read by the same `Line | Circle | Arc | Spline` set.
        let g1 = Constraint::new_geometric(
            GeometricConstraint::SmoothTangent,
            vec![pl, line_ref()],
            ConstraintPriority::High,
        );
        assert!(
            g1.validate_shape().is_err(),
            "a polyline has no tangent frame for G1 continuity"
        );
        // …and `PointOnCurve`, which the polyline evaluator DOES
        // implement, is untouched.
        let on_curve = Constraint::new_geometric(
            GeometricConstraint::PointOnCurve,
            vec![p, pl],
            ConstraintPriority::High,
        );
        assert!(on_curve.validate_shape().is_ok());
        assert_eq!(on_curve.degrees_of_freedom_removed(), 1);
        assert!(
            !approx_eq(
                s.evaluate_constraint_error(&on_curve)[0],
                UNSUPPORTED_CONSTRAINT_RESIDUAL,
                1e-12
            ),
            "PointOnCurve against a polyline is a real residual"
        );
    }

    #[test]
    fn parallel_circles_is_refused() {
        let mut s = ConstraintSolver::new();
        let (c1, c2) = (circle_ref(), circle_ref());
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(5.0, 1.0), 3.0, false, false),
        );
        // Two circles have no direction to be parallel. The old
        // `get_line_direction` handed each of them `UNIT_X`, whose cross
        // product is exactly 0.0 — the constraint reported itself
        // satisfied on geometry it had never measured, and the DOF tally
        // subtracted an angle nothing was holding.
        let c = Constraint::new_geometric(
            GeometricConstraint::Parallel,
            vec![c1, c2],
            ConstraintPriority::High,
        );
        assert_refused(&s, &c);
        assert!(
            s.get_line_direction(&c1).is_none(),
            "a circle has no line direction to read"
        );
    }

    #[test]
    fn tangent_of_two_circles_reports_the_gap_between_them() {
        let mut s = ConstraintSolver::new();
        let (c1, c2) = (circle_ref(), circle_ref());
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(5.0, 1.0), 3.0, false, false),
        );
        // Two circles that visibly do not touch: the residual is the real
        // gap, never 0 (an old arm answered 0.0 here). The centres are
        // sqrt(26) apart; from outside they would touch at 2 + 3 = 5, from
        // inside at 3 - 2 = 1, and the outside case is the nearer.
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Tangent, &[c1, c2]);
        assert_eq!(errs.len(), 1);
        assert!((errs[0] - (26f64.sqrt() - 5.0)).abs() < 1e-12, "{errs:?}");
        // Same centres, one circle well inside the other: the inside case.
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(0.5, 0.0), 6.0, false, false),
        );
        let errs = s.evaluate_geometric_constraint(&GeometricConstraint::Tangent, &[c1, c2]);
        assert!((errs[0] - (0.5 - 4.0)).abs() < 1e-12, "{errs:?}");
    }

    #[test]
    fn horizontal_on_a_circle_is_refused() {
        let mut s = ConstraintSolver::new();
        let c = circle_ref();
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        let con = Constraint::new_geometric(
            GeometricConstraint::Horizontal,
            vec![c],
            ConstraintPriority::High,
        );
        // `UNIT_X.y` is 0.0, so a circle read as PERFECTLY horizontal.
        assert_refused(&s, &con);
    }

    #[test]
    fn equal_of_a_line_and_a_circle_is_refused() {
        let mut s = ConstraintSolver::new();
        let (l, c) = (line_ref(), circle_ref());
        s.add_entity(
            l,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.0, 0.0), false, false),
        );
        s.add_entity(
            c,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        // A length and a radius are not comparable dimensions. The old
        // `_ => vec![0.0]` arm called them equal.
        let con = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![l, c],
            ConstraintPriority::High,
        );
        assert_refused(&s, &con);
    }

    #[test]
    fn distance_between_a_point_and_a_spline_is_refused() {
        let mut s = ConstraintSolver::new();
        let p = point_ref();
        let sp = spline_ref();
        s.add_entity(p, EntityState::point(Point2d::new(9.0, 9.0), false));
        s.add_entity(sp, sample_bspline_state());
        // Same fabrication as `Coincident`: the "distance to a spline"
        // the old accessor measured was the distance to its first
        // control point, reported as an exact dimension.
        let con = distance(p, sp, 3.0);
        assert_refused(&s, &con);
    }

    #[test]
    fn equal_rectangles_budget_two_rows_and_two_dofs() {
        // The row budget has always been 2 (width AND height); the DOF
        // debit said 1, so a solved pair of rectangles read one DOF
        // under-constrained forever. Solver-level half of
        // `equal_rectangles_remove_two_dofs` in `sketch_solver`.
        let mut s = ConstraintSolver::new();
        let (r1, r2) = (rect_ref(), rect_ref());
        s.add_entity(
            r1,
            EntityState::rectangle(Point2d::ORIGIN, 4.0, 2.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(
                Point2d::new(9.0, 9.0),
                6.0,
                5.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let con = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![r1, r2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&con), 2);
        assert_eq!(s.evaluate_constraint_error(&con).len(), 2);
        assert_eq!(
            con.degrees_of_freedom_removed(),
            2,
            "a rectangle pair equates width AND height"
        );
        // The ellipse pairing is the same shape of claim.
        let (e1, e2) = (ellipse_ref(), ellipse_ref());
        s.add_entity(
            e1,
            EntityState::ellipse(Point2d::ORIGIN, 4.0, 2.0, 0.0, false, false, false, false),
        );
        s.add_entity(
            e2,
            EntityState::ellipse(
                Point2d::new(9.0, 9.0),
                6.0,
                5.0,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        let ell = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![e1, e2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&ell), 2);
        assert_eq!(ell.degrees_of_freedom_removed(), 2);
        // …and the one-scalar pairings stay at one.
        let (c1, c2) = (circle_ref(), circle_ref());
        s.add_entity(c1, EntityState::circle(Point2d::ORIGIN, 2.0, false, false));
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(9.0, 0.0), 3.0, false, false),
        );
        let round = Constraint::new_geometric(
            GeometricConstraint::Equal,
            vec![c1, c2],
            ConstraintPriority::High,
        );
        assert_eq!(s.constraint_error_count(&round), 1);
        assert_eq!(round.degrees_of_freedom_removed(), 1);
    }

    #[test]
    fn dof_removed_agrees_with_error_count_for_every_kind_and_pairing() {
        // The two functions are read by different consumers -
        // `constraint_error_count` sizes the Jacobian,
        // `degrees_of_freedom_removed` sizes the DOF verdict - and
        // nothing made them agree. `Equal` on two rectangles budgeted 2
        // rows and debited 1 DOF for as long as both existed.
        //
        // Four properties, over EVERY kind crossed with a battery of
        // pairings (well-formed and mismatched alike):
        //
        //   (0)  the row budget equals the evaluated row count, or
        //        `compute_jacobian` indexes out of bounds;
        //   (i)  DOF removed EQUALS the row count, except for a short
        //        list of kinds named below, each with its reason. `<=`
        //        was too weak: it cannot see a constraint that budgets
        //        two rows and debits one, which is the exact defect
        //        this task fixed on `Equal`;
        //   (ii) an undefined SHAPE debits zero DOF and refuses in
        //        every row - the door, the DOF tally and the solver
        //        reading one definition of shape;
        //   (iii) a defined shape whose kind IS numerically enforced
        //        produces a real residual, not a refusal - which is
        //        what stops (ii) from being satisfied by a table that
        //        refuses everything, and what caught the door blessing
        //        `Curvature([polyline, point])` when
        //        `curvature_at_point_foot` has no polyline arm.
        let mut s = ConstraintSolver::new();
        let (p1, p2, p3) = (point_ref(), point_ref(), point_ref());
        let (l1, l2) = (line_ref(), line_ref());
        let (l3, l4) = (line_ref(), line_ref());
        let (c1, c2) = (circle_ref(), circle_ref());
        let (a1, a2) = (arc_ref(), arc_ref());
        let (r1, r2) = (rect_ref(), rect_ref());
        let (el1, el2) = (ellipse_ref(), ellipse_ref());
        let sp = spline_ref();
        let pl = polyline_ref();
        s.add_entity(p1, EntityState::point(Point2d::new(0.0, 0.0), false));
        s.add_entity(p2, EntityState::point(Point2d::new(4.0, 0.0), false));
        s.add_entity(p3, EntityState::point(Point2d::new(2.0, 3.0), false));

        // Every line in the battery is a DERIVED SEGMENT, the shape
        // production actually builds (`Sketch::add_line` takes two
        // points). A legacy (point, direction) line has no length and
        // no endpoints, so `Length`, `Equal` and `Offset` on one
        // refuse - which would make property (iii) unreadable for
        // three kinds at once.
        //
        // Deliberately off-lattice coordinates: a legitimate residual
        // that lands on exactly `UNSUPPORTED_CONSTRAINT_RESIDUAL`
        // (1.0) is indistinguishable from a refusal BY VALUE, and
        // property (iii) would read a real measurement as a refusal.
        // With the obvious fixture - directions (1, 0) and (1, 1) -
        // the Parallel cross product IS 1.0, and with (1, 3) the
        // Perpendicular dot product is.
        let (l1a, l1b) = (point_ref(), point_ref());
        let (l2a, l2b) = (point_ref(), point_ref());
        s.add_entity(l1a, EntityState::point(Point2d::new(0.1, 0.2), false));
        s.add_entity(l1b, EntityState::point(Point2d::new(1.4, 0.9), false)); // dir (1.3, 0.7)
        s.add_entity(l2a, EntityState::point(Point2d::new(0.0, 5.0), false));
        s.add_entity(l2b, EntityState::point(Point2d::new(0.9, 7.1), false)); // dir (0.9, 2.1)
        s.add_entity(l1, EntityState::segment_between(l1a, l1b));
        s.add_entity(l2, EntityState::segment_between(l2a, l2b));

        // A JOINED pair: l3 ends where l4 begins, so the continuity
        // kinds have a real join to measure and are NOT exempt from
        // property (iii) on this cell. (Two full circles genuinely
        // have no join - that exemption is state, not shape.)
        let (j0, j1, j2) = (point_ref(), point_ref(), point_ref());
        s.add_entity(j0, EntityState::point(Point2d::new(10.0, 0.0), false));
        s.add_entity(j1, EntityState::point(Point2d::new(12.0, 1.0), false));
        s.add_entity(j2, EntityState::point(Point2d::new(14.0, 3.0), false));
        s.add_entity(l3, EntityState::segment_between(j0, j1));
        s.add_entity(l4, EntityState::segment_between(j1, j2));

        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(1.1, 1.2), 2.3, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(6.3, 4.4), 3.7, false, false),
        );
        s.add_entity(
            a1,
            EntityState::arc(Point2d::new(5.2, 2.4), 2.9, 0.5, 2.0, false, false, false)
                .with_arc_ccw(true),
        );
        s.add_entity(
            a2,
            EntityState::arc(Point2d::new(-5.1, 2.2), 4.3, 1.1, 2.6, false, false, false)
                .with_arc_ccw(true),
        );
        s.add_entity(
            r1,
            EntityState::rectangle(Point2d::ORIGIN, 4.3, 2.7, 0.0, false, false, false, false),
        );
        s.add_entity(
            r2,
            EntityState::rectangle(
                Point2d::new(9.2, 9.4),
                6.9,
                5.3,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(
            el1,
            EntityState::ellipse(Point2d::ORIGIN, 4.3, 2.7, 0.0, false, false, false, false),
        );
        s.add_entity(
            el2,
            EntityState::ellipse(
                Point2d::new(9.2, 9.4),
                6.9,
                5.3,
                0.0,
                false,
                false,
                false,
                false,
            ),
        );
        s.add_entity(sp, sample_bspline_state());
        s.add_entity(
            pl,
            EntityState::polyline(
                vec![
                    Point2d::new(20.0, 0.0),
                    Point2d::new(21.3, 0.7),
                    Point2d::new(22.1, 2.4),
                ],
                false,
                false,
            ),
        );

        use ConstraintPriority::High;
        let kinds: Vec<ConstraintType> = vec![
            ConstraintType::Geometric(GeometricConstraint::Coincident),
            ConstraintType::Geometric(GeometricConstraint::Parallel),
            ConstraintType::Geometric(GeometricConstraint::Perpendicular),
            ConstraintType::Geometric(GeometricConstraint::Tangent),
            ConstraintType::Geometric(GeometricConstraint::Concentric),
            ConstraintType::Geometric(GeometricConstraint::Equal),
            ConstraintType::Geometric(GeometricConstraint::Horizontal),
            ConstraintType::Geometric(GeometricConstraint::Vertical),
            ConstraintType::Geometric(GeometricConstraint::Symmetric),
            ConstraintType::Geometric(GeometricConstraint::PointOnCurve),
            ConstraintType::Geometric(GeometricConstraint::Midpoint),
            ConstraintType::Geometric(GeometricConstraint::Collinear),
            ConstraintType::Geometric(GeometricConstraint::SmoothTangent),
            ConstraintType::Geometric(GeometricConstraint::CurvatureContinuity),
            ConstraintType::Geometric(GeometricConstraint::EqualArea),
            ConstraintType::Geometric(GeometricConstraint::EqualPerimeter),
            ConstraintType::Geometric(GeometricConstraint::Centroid),
            ConstraintType::Geometric(GeometricConstraint::IntersectionAngle(1.0)),
            ConstraintType::Geometric(GeometricConstraint::Offset),
            ConstraintType::Geometric(GeometricConstraint::MultiTangent),
            ConstraintType::Geometric(GeometricConstraint::CurvatureExtremum),
            ConstraintType::Geometric(GeometricConstraint::ContactConstraint),
            ConstraintType::Dimensional(DimensionalConstraint::Distance(4.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Angle(1.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Radius(2.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Diameter(4.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Length(4.0)),
            ConstraintType::Dimensional(DimensionalConstraint::XCoordinate(0.0)),
            ConstraintType::Dimensional(DimensionalConstraint::YCoordinate(0.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Area(4.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Perimeter(8.0)),
            ConstraintType::Dimensional(DimensionalConstraint::ArcLength(3.0)),
            ConstraintType::Dimensional(DimensionalConstraint::Curvature(0.5)),
            ConstraintType::Dimensional(DimensionalConstraint::Slope(1.0)),
            ConstraintType::Dimensional(DimensionalConstraint::AspectRatio(2.0)),
            ConstraintType::Dimensional(DimensionalConstraint::CenterOfMass { x: 1.0, y: 1.0 }),
            ConstraintType::Dimensional(DimensionalConstraint::OffsetDistance(2.0)),
            ConstraintType::Dimensional(DimensionalConstraint::MinDistance(1.0)),
            ConstraintType::Dimensional(DimensionalConstraint::MaxDistance(9.0)),
            ConstraintType::Dimensional(DimensionalConstraint::MomentOfInertia(1.0)),
        ];
        // TRIPWIRE: 22 `GeometricConstraint` variants + 18
        // `DimensionalConstraint` variants. A new kind that is not
        // added to this list is a kind whose shape table nobody
        // checked, which is how `Curvature([polyline, point])` got in.
        assert_eq!(
            kinds.len(),
            40,
            "a constraint kind was added without a cell in this battery"
        );

        let pairings: Vec<Vec<EntityRef>> = vec![
            vec![p1],
            vec![l1],
            vec![c1],
            vec![a1],
            vec![r1],
            vec![el1],
            vec![sp],
            vec![pl],
            vec![p1, p2],
            vec![p1, l1],
            vec![p1, c1],
            vec![p1, sp],
            vec![p1, pl],
            vec![l1, l2],
            vec![l3, l4],
            vec![l1, c1],
            vec![c1, l1],
            vec![c1, c2],
            vec![a1, a2],
            vec![c1, a1],
            vec![r1, r2],
            vec![el1, el2],
            vec![r1, c1],
            vec![sp, p1],
            // The `[curve, point]` family, one cell per carrier kind:
            // the polyline cell is the one that caught the door
            // blessing a curvature residual that does not exist.
            vec![pl, p1],
            vec![l1, p1],
            vec![c1, p1],
            vec![a1, p1],
            vec![p1, p2, p3],
            vec![p1, p2, l1],
            vec![a1, a2, l1],
            vec![l1, l2, p1],
            vec![c1, c2, p1],
            vec![a1, p1, p2],
            vec![l1, c1, c2],
            vec![p1, p2, p3, l1],
        ];

        for kind in &kinds {
            for entities in &pairings {
                let con = match *kind {
                    ConstraintType::Geometric(g) => {
                        Constraint::new_geometric(g, entities.clone(), High)
                    }
                    ConstraintType::Dimensional(d) => {
                        Constraint::new_dimensional(d, entities.clone(), High)
                    }
                };
                let rows = s.evaluate_constraint_error(&con);
                let budget = s.constraint_error_count(&con);
                let dof = con.degrees_of_freedom_removed();
                let label = format!("{kind:?} on {:?}", con.entity_kind_names());
                // (0) the row-budget contract `compute_jacobian`
                // depends on.
                assert_eq!(rows.len(), budget, "row budget vs rows for {label}");
                let all_refused = rows
                    .iter()
                    .all(|r| approx_eq(*r, UNSUPPORTED_CONSTRAINT_RESIDUAL, 1e-12));
                if !con.shape_is_defined() {
                    // (ii)
                    assert_eq!(dof, 0, "{label} is undefined but debits {dof} DOF");
                    assert!(all_refused, "{label} is undefined but does not refuse");
                    assert!(
                        con.validate_shape().is_err(),
                        "{label} is undefined but the door accepts it"
                    );
                    continue;
                }

                // (i) EQUALITY of DOF removed and rows, except for
                // these kinds - each exempt for a named reason, and
                // each pinned to the exact DOF it may claim instead.
                let rank_deficient: Option<usize> = match con.constraint_type {
                    // The angle residual is a 2-vector unit-difference
                    // (`angle_residual`): both rows encode the ONE
                    // relation the constraint states, so it is rank 1
                    // at the solution and removes 1 DOF from 2 rows.
                    ConstraintType::Dimensional(DimensionalConstraint::Angle(_))
                    | ConstraintType::Geometric(GeometricConstraint::IntersectionAngle(_)) => {
                        Some(1)
                    }
                    // A one-sided bound is INACTIVE when satisfied and
                    // never pins a parameter to a value: 1 row, 0 DOF,
                    // by design (the D-Cubed convention).
                    ConstraintType::Dimensional(
                        DimensionalConstraint::MinDistance(_)
                        | DimensionalConstraint::MaxDistance(_),
                    ) => Some(0),
                    // Recognised kinds with no residual at all. They
                    // emit a refuse row so a solve can never claim
                    // them satisfied, and remove 0 DOF so a tally can
                    // never claim them constraining.
                    ConstraintType::Geometric(GeometricConstraint::ContactConstraint)
                    | ConstraintType::Dimensional(DimensionalConstraint::MomentOfInertia(_)) => {
                        Some(0)
                    }
                    _ => None,
                };
                match rank_deficient {
                    Some(expected_dof) => assert_eq!(
                        dof, expected_dof,
                        "{label} is a named rank-deficient kind and must remove exactly \
                         {expected_dof} DOF"
                    ),
                    None => assert_eq!(
                        dof,
                        rows.len(),
                        "{label} must remove exactly one DOF per residual row"
                    ),
                }

                // (iii) - the enforced kinds must actually measure.
                //
                // G1/G2 continuity is the one pair of kinds whose
                // support is a STATE question as well as a shape one:
                // two curves of the right kinds may still have no JOIN
                // to be continuous across (two full circles own no
                // endpoints), and `continuity_pair` refuses that at
                // evaluation time. The `[l3, l4]` cell is a genuinely
                // joined pair, so those kinds are still measured here.
                let joined_pair = con.entities.as_slice() == [l3, l4];
                let join_dependent = matches!(
                    con.constraint_type,
                    ConstraintType::Geometric(
                        GeometricConstraint::SmoothTangent
                            | GeometricConstraint::CurvatureContinuity
                    )
                ) && !joined_pair;
                if con.constraint_type.is_numerically_enforced() && !join_dependent {
                    assert!(
                        !all_refused,
                        "{label} is a DEFINED shape but refuses in every row"
                    );
                }
            }
        }
    }

    #[test]
    fn a_shape_refused_constraint_is_not_enforced_so_no_plan_claims_it() {
        // `dr_plan::plan_component` refuses to plan a component that
        // carries an UNENFORCED constraint, because no placement step
        // could ever satisfy one - a plan that claimed to place the
        // component would be a lie. `is_numerically_enforced` answers
        // that at the TYPE level only, so a `Parallel` between two
        // circles - a kind that IS enforced, in a shape that is not -
        // was handed to the planner as though it pinned an angle.
        // `PlanConstraint::enforced` now reads both.
        let mut s = ConstraintSolver::new();
        let (c1, c2) = (circle_ref(), circle_ref());
        let (l1, l2) = (line_ref(), line_ref());
        s.add_entity(
            c1,
            EntityState::circle(Point2d::new(0.0, 0.0), 2.0, false, false),
        );
        s.add_entity(
            c2,
            EntityState::circle(Point2d::new(9.0, 1.0), 3.0, false, false),
        );
        s.add_entity(
            l1,
            EntityState::line(Point2d::ORIGIN, Vector2d::new(1.3, 0.7), false, false),
        );
        s.add_entity(
            l2,
            EntityState::line(
                Point2d::new(0.0, 5.0),
                Vector2d::new(0.9, 2.1),
                false,
                false,
            ),
        );

        let bad = Constraint::new_geometric(
            GeometricConstraint::Parallel,
            vec![c1, c2],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![bad]);
        let (entities, constraints) = s.extract_plan_inputs().expect("plan inputs");
        assert_eq!(constraints.len(), 1);
        assert!(
            !constraints[0].enforced,
            "a shape the kernel defines no residual for is not enforceable"
        );
        assert!(
            super::super::dr_plan::plan_component(&entities, &constraints).is_none(),
            "and no component carrying it may be planned"
        );

        // The same kind, in a shape the kernel DOES define, is still
        // enforced - the guard narrows nothing it should not.
        let good = Constraint::new_geometric(
            GeometricConstraint::Parallel,
            vec![l1, l2],
            ConstraintPriority::High,
        );
        s.set_constraints(vec![good]);
        let (_, constraints) = s.extract_plan_inputs().expect("plan inputs");
        assert!(constraints[0].enforced, "Parallel on two lines is enforced");
    }

    #[test]
    fn undefined_shape_refusal_names_the_expected_arity_and_kinds() {
        let con = Constraint::new_geometric(
            GeometricConstraint::Parallel,
            vec![circle_ref(), circle_ref()],
            ConstraintPriority::High,
        );
        let err = con.validate_shape().expect_err("two circles are not lines");
        let msg = err.to_string();
        assert!(msg.contains("exactly 2 lines"), "expectation named: {msg}");
        assert!(msg.contains("circle, circle"), "kinds named: {msg}");
        assert!(
            !msg.contains("  "),
            "no absorbed indentation in a user-facing message: {msg}"
        );
    }
}
