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
    /// The pair has no closed form or swept-family solution here; it needs
    /// the marcher, which this phase does not provide.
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
    /// A numerical step failed (a singular system, a non-finite value).
    #[error("general SSI: numerical failure: {0}")]
    Numerical(&'static str),
}
