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
    /// A branch, or that there is no other, could not be proved: the
    /// surfaces are tangent somewhere, or a proof ran past its limits.
    #[error("general SSI: the intersection could not be proved: {0}")]
    Unproved(&'static str),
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

/// Why a face of the model could not be read as a domain on its surface.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum DomainError {
    /// A face, loop, edge, curve, vertex or surface the face names is not in
    /// the model.
    #[error("face domain: the model has no {0}")]
    Missing(&'static str),
    /// The surface is not one of the five analytic kinds, or is degenerate.
    #[error("face domain: {0}")]
    Surface(GeneralSsiError),
    /// An edge's curve could not be read.
    #[error("face domain: edge {edge}: {error}")]
    Curve {
        /// The edge's id.
        edge: u32,
        /// Why its curve was refused.
        error: CsiError,
    },
    /// The kernel surface would not say where it is or which way it faces.
    #[error("face domain: the kernel surface would not give its {0}")]
    Kernel(&'static str),
    /// A closed edge's vertex lies off its curve.
    #[error("face domain: edge {edge}'s vertex lies {gap:e} mm off its curve")]
    VertexOffCurve {
        /// The edge's id.
        edge: u32,
        /// How far, mm.
        gap: f64,
    },
    /// Consecutive edges of a loop do not meet within the tolerance.
    #[error("face domain: loop {lp} has a gap of {gap:e} mm after its trim {trim}")]
    Gap {
        /// The loop's index in the face (0 is the outer loop).
        lp: usize,
        /// The trim before the gap.
        trim: usize,
        /// The gap, mm.
        gap: f64,
    },
    /// A loop does not close in the parameter plane after lifting, by a
    /// whole number of periods or at a pole.
    #[error("face domain: loop {lp} does not close in the parameter plane (off by ({du}, {dv}))")]
    LoopNotClosed {
        /// The loop's index in the face.
        lp: usize,
        /// How far its end image lies from its start image, along `u`.
        du: f64,
        /// And along `v`.
        dv: f64,
    },
    /// The loops that wind round a period cannot bound a face: the material
    /// would run off an open end of the surface, or the loops do not
    /// alternate sides.
    #[error("face domain: the loops winding round the surface cannot bound it ({0})")]
    Windings(&'static str),
    /// The loops do not bound a finite region of an open surface, or two of
    /// them each claim the outside.
    #[error("face domain: the loops do not bound the face ({0})")]
    Unbounded(&'static str),
}

/// Why the general boolean refused. Every refusal is returned before
/// anything is written to the model.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum GeneralBooleanError {
    /// A face of an operand lies on a surface this phase does not take: a
    /// cone or a torus (phases P3d2 to P3d4). Phase P3d1 takes planes,
    /// cylinders and spheres.
    #[error("general boolean: face {face} of solid {solid} is a {kind}, not taken yet")]
    UnsupportedSurface {
        /// The operand.
        solid: u32,
        /// The face.
        face: u32,
        /// The surface's kind.
        kind: &'static str,
    },
    /// Two faces of different operands meet along a branch the pipeline does
    /// not take: one fitted to the intersection, not the intersection itself.
    #[error("general boolean: a {a} face against a {b} face is not intersected yet")]
    UnsupportedPair {
        /// The first face's surface kind.
        a: &'static str,
        /// The second face's surface kind.
        b: &'static str,
    },
    /// The operands touch in a way this phase does not resolve: a face
    /// tangent to another at a point or along a curve, or a cut along a
    /// cylinder's seam.
    #[error("general boolean: {0}")]
    UnsupportedContact(String),
    /// An edge's curve is not one the pipeline cuts: a line, a circle or an
    /// ellipse or an arc of one, or a branch of two surfaces' intersection.
    #[error("general boolean: edge {edge}'s curve is not a line, circle, ellipse or intersection branch")]
    UnsupportedCurve {
        /// The edge.
        edge: u32,
    },
    /// An operand face that the pipeline cannot cut, and need not, but whose
    /// share of the solid the exact boundary integral does not measure. Taken
    /// whole its share is needed; carries the integral's reason.
    #[error("general boolean: face {face} is clear of the cut, but cannot be measured: {why}")]
    UnmeasuredFace {
        /// The face.
        face: u32,
        /// The integral's reason.
        why: String,
    },
    /// The model has no such solid, or an entity the solid names is missing.
    #[error("general boolean: the model has no {0}")]
    Missing(&'static str),
    /// A face could not be read as a domain on its surface.
    #[error("general boolean: {0}")]
    Domain(DomainError),
    /// A curve meeting or the vertex pool refused.
    #[error("general boolean: {0}")]
    Curve(CsiError),
    /// A surface–surface intersection refused.
    #[error("general boolean: {0}")]
    Ssi(GeneralSsiError),
    /// A face's pieces could not be traced into regions.
    #[error("general boolean: face split: {0}")]
    Arrangement(&'static str),
    /// A face's boundary and cuts could not be traced into regions.
    #[error("general boolean: face {face} of solid {solid} does not split: {what}")]
    Split {
        /// The operand solid and its face.
        solid: u32,
        face: u32,
        /// What stopped the trace.
        what: &'static str,
    },
    /// No ray from a region told whether it lies inside the other solid.
    #[error("general boolean: could not tell whether a piece of face {face} lies inside the other solid")]
    Undecided {
        /// The operand face the piece was cut from.
        face: u32,
    },
    /// The kept faces do not close into bodies.
    #[error("general boolean: the result does not sew: {0}")]
    Sew(String),
    /// The result is the empty solid, as `boolean_operation` reports with
    /// `OperationError::EmptyResult`.
    #[error("general boolean: the result is the empty solid")]
    EmptyResult,
    /// `A ∖ B` where the tool never touches the target, refused because the
    /// caller asked (`BooleanOptions::refuse_disjoint_difference`), as
    /// `boolean_operation`'s `OperationError::DisjointDifference`.
    #[error("general boolean: the tool never touches the target")]
    DisjointDifference,
    /// [`Self::DisjointDifference`] of one tool of a cut by many: the others
    /// may cut, and the call is refused whole.
    #[error("general boolean: tool {tool} never touches the target")]
    DisjointTool {
        /// The tool, as the caller named it.
        tool: u32,
    },
    /// A pre-flight check or a write to the model refused.
    #[error("general boolean: {0}")]
    Operation(String),
    /// A result the kernel's exact boundary integral does not measure: its
    /// mesh value would be served in its place, and is not held to the
    /// exact one's accuracy. Carries the integral's reason.
    #[error("general boolean: {0}")]
    Unmeasured(String),
    /// A result whose certificate does not call it a solid (the flags that
    /// failed are named), where no tangent, curved or thin contact explains
    /// it ([`Self::UnsupportedContact`] where one does).
    #[error("general boolean: the result does not certify as a solid: {0}")]
    Uncertified(String),
    /// The exact boundary integral of the written result and the boolean's
    /// own measure of its faces disagree past both their error bounds: one
    /// of them is wrong, and the result is not answered.
    #[error("general boolean: the result's two exact measures disagree: {0}")]
    MeasureDisagrees(String),
    /// A witness point just off a region of an operand face is placed by the
    /// point query on the result other than the operands and the op's table
    /// place it.
    #[error("general boolean: a witness disagrees: {0}")]
    WitnessDisagrees(String),
}

impl From<DomainError> for GeneralBooleanError {
    fn from(e: DomainError) -> Self {
        GeneralBooleanError::Domain(e)
    }
}

impl From<GeneralSsiError> for GeneralBooleanError {
    fn from(e: GeneralSsiError) -> Self {
        GeneralBooleanError::Ssi(e)
    }
}

impl From<CsiError> for GeneralBooleanError {
    fn from(e: CsiError) -> Self {
        GeneralBooleanError::Curve(e)
    }
}
