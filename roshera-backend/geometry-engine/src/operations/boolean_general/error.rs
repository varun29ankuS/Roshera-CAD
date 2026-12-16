//! The general boolean's typed refusals. An intersection outside what the
//! module can certify comes back as one of these, never as an approximation
//! labelled exact.

use thiserror::Error;

/// Why a general surface–surface intersection was refused.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum GeneralSsiError {
    /// The surface is not one of the five analytic kinds.
    #[error("general SSI: unsupported surface kind {0}")]
    UnsupportedSurface(&'static str),
    /// The surface's sizes or axes are degenerate.
    #[error("general SSI: degenerate surface ({0})")]
    DegenerateSurface(&'static str),
    /// The pair has no closed form or swept-family solution. Since P2b the
    /// marcher answers every such pair of the five analytic kinds, so
    /// [`crate::operations::boolean_general::intersect`] no longer returns
    /// this; it stays for callers that ask for a closed form alone.
    #[error("general SSI: no closed form for {a} x {b}")]
    NoClosedForm {
        /// The first surface's kind.
        a: &'static str,
        /// The second surface's kind.
        b: &'static str,
    },
    /// A branch is shorter than the tolerance: there is no curve to fit.
    #[error("general SSI: an intersection branch is shorter than the tolerance")]
    ShortBranch,
    /// The fit did not bring every span within half the tolerance of both
    /// surfaces inside its cap of rounds and points.
    #[error(
        "general SSI: intersection curve did not reach tolerance after {rounds} rounds \
         ({points} points, worst span error {worst:e} mm)"
    )]
    FitCapExceeded {
        /// Refinement rounds run.
        rounds: usize,
        /// Points in the last interpolant.
        points: usize,
        /// The largest span error measured in the last round, in mm.
        worst: f64,
    },
    /// The marcher ran past one of its work bounds: the cell pairs it
    /// examines, the smallest pairs it searches, the steps of one walk, or
    /// the branches it traces.
    #[error("general SSI: the marcher exceeded its bound of {limit} {what}")]
    MarchBudget {
        /// What was counted.
        what: &'static str,
        /// The bound.
        limit: usize,
    },
    /// The surfaces meet at a point where one has no single normal (a cone's
    /// apex, a spindle torus's pinch), which the marcher does not step
    /// through.
    #[error("general SSI: the surfaces meet at a singular point: {0}")]
    Singular(&'static str),
    /// Neither surface is bounded and the region is empty: there is nowhere
    /// to march.
    #[error("general SSI: no bounded region to march in")]
    Unbounded,
    /// A numerical step failed (a singular system, a non-finite value).
    #[error("general SSI: numerical failure: {0}")]
    Numerical(&'static str),
}

/// Why a curve × surface or curve × curve intersection, or a vertex pool
/// insertion, was refused.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum CsiError {
    /// The parameter range is not finite, runs backwards, or lies outside
    /// the curve's own range.
    #[error("curve intersection: bad parameter range ({0})")]
    BadRange(&'static str),
    /// The curve's sizes are degenerate (a line of zero length, a conic the
    /// kernel's own points do not follow).
    #[error("curve intersection: degenerate curve ({0})")]
    DegenerateCurve(&'static str),
    /// The bounded search ran past one of its work bounds.
    #[error("curve intersection: exceeded its bound of {limit} {what}")]
    Budget {
        /// What was counted.
        what: &'static str,
        /// The bound.
        limit: usize,
    },
    /// A numerical step failed: a curve evaluation failed or was not finite,
    /// or a hit could not be brought within the tolerance of the surface.
    #[error("curve intersection: numerical failure: {0}")]
    Numerical(&'static str),
    /// A point or tolerance given to the vertex pool is not finite, or a
    /// tolerance is not positive.
    #[error("vertex pool: {0}")]
    NotFinite(&'static str),
}
