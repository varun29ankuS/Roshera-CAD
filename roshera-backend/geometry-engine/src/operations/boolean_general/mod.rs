//! The general boolean pipeline, built alongside the old one (phase P2 of
//! `Roshera-vault/specs/2026-12-16-general-boolean-port.md`).
//!
//! This phase holds the pipeline's first stages, self-contained and not yet
//! called by `boolean_operation`:
//!
//! - [`tol`]: one linear tolerance, `LINEAR = 1e-7` mm, with the angular and
//!   tangent tolerances derived from it. No module here keeps its own epsilon.
//! - [`curve`]: [`IntersectionCurve`], a cubic B-spline plus the two surfaces
//!   it lies on, held to the fit contract (every span within `0.5 · LINEAR` of
//!   both surfaces and of the closed form at ¼, ½ and ¾).
//! - [`ssi`]: the intersection of two analytic surfaces (plane, cylinder,
//!   cone, sphere, torus) in general position, exactly where a closed form
//!   exists and along a swept family where one sweeps; every other pair is a
//!   typed refusal.
//!
//! The methods are ported from springrep (MIT OR Apache-2.0, Copyright (c)
//! 2026 Springcraft, Inc.); each ported file names its source, and
//! `geometry-engine/NOTICE` carries the licence.
//
// gate: allow-ungated because phase P2 builds this module alongside the old
// boolean on purpose; phase P3 wires it into the pipeline and its first
// production call site lands with that switch (spec, "Phases").

pub mod curve;
pub mod error;
pub(crate) mod jet;
pub(crate) mod numeric;
pub(crate) mod spline;
pub mod ssi;
pub mod surface;
pub mod swept;
pub mod tol;

pub use curve::IntersectionCurve;
pub use error::GeneralSsiError;
pub use ssi::{
    intersect, intersect_surfaces, BranchCurve, IntersectionBranch, SurfaceIntersection,
};
pub use surface::{AnalyticSurface, Frame};
pub use swept::SweptBranch;
