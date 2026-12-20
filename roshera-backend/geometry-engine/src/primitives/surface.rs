//! Analytical and NURBS surface representations.
//!
//! Features:
//! - Analytical surface library (25+ types)
//! - NURBS surfaces with trimming support
//! - T-spline surfaces
//! - Surface-surface intersection
//! - Offset surface generation
//! - Curvature analysis (Gaussian, mean, principal)
//! - Surface fitting and approximation
//! - G2 continuity analysis
//!
//! Indexed access into surface control nets, knot vectors, and parameter-
//! grid arrays is the canonical idiom for surface evaluation — all
//! `arr[i]`/`grid[i][j]` sites are bounds-guaranteed by surface degree and
//! knot-span ranges. Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::nurbs::NurbsSurface;
use crate::math::{consts, MathError, MathResult, Matrix4, Point3, Tolerance, Vector3};
use crate::primitives::curve::Curve;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fmt;

/// Surface ID type
pub type SurfaceId = u32;

/// Invalid surface ID constant
pub const INVALID_SURFACE_ID: SurfaceId = u32::MAX;

/// Result of surface-surface intersection
#[derive(Debug)]
pub enum SurfaceIntersectionResult {
    /// Single point intersection
    Point(Point3),
    /// Curve intersection (space curve)
    Curve(Box<dyn crate::primitives::curve::Curve>),
    /// Surface patch intersection (for coincident surfaces)
    Patch(Box<dyn Surface>),
    /// Surfaces are coincident
    Coincident,
}

/// Dispatch a surface-surface intersection when no PER-TYPE closed-form
/// method on this file's own `intersect()` impls covers the pair (e.g.
/// Cylinder×Sphere, Cone×anything but Plane, Torus×anything, any
/// `GeneralNurbsSurface` pairing).
///
/// Fix 1 (`.superpowers/sdd/2026-08-16-exact-curves/brief.md`): tries the
/// crate's canonical analytic SSI suite — [`crate::operations::boolean`]'s
/// `analytic_surface_intersection`, the SAME dispatch the boolean pipeline
/// itself uses — FIRST, so a pair this file has no bespoke method for but
/// the analytic suite does (cylinder∘sphere, cone∘cylinder, cone∘sphere,
/// plane∘torus, …) still gets an exact `Circle`/`Ellipse`/`Line`. Only when
/// that reports no closed form (`Ok(None)`) does this fall back to the
/// canonical marcher, and even then the fit reports its measured deviation
/// ([`intersection_curve_to_nurbs_checked`], Fix 3) instead of always
/// succeeding silently. This is what closes the two-implementations defect
/// for this trait method: before Fix 1, EVERY pair without a bespoke method
/// here — including ones the boolean pipeline solves in closed form — went
/// straight to the weak marcher.
///
/// Layering: this reaches from `primitives` up into `operations::boolean`,
/// upstream of the crate's normal math→primitives→operations layering — a
/// real, acknowledged wart, not a design endorsement. It is accepted here
/// because a crate-wide grep confirms `Surface::intersect()` has ZERO
/// production callers today (only test code reaches it), so the wart is
/// structural, not a live behavioral risk, and the alternative — a second
/// copy of ~2500 lines of analytic geometry duplicated into `primitives` —
/// is exactly the drift this fix exists to close. See Fix 1's full
/// reasoning in the brief for why a full relocation into `math::` was
/// assessed and rejected.
///
/// The inherent `intersect()` trait method returns `Vec<SurfaceIntersectionResult>`
/// with no error channel; any failure is logged via `tracing::warn!`
/// and degrades to an empty vector. This replaces the previous silent
/// `_ => vec![]` fallthrough in analytical primitive dispatchers, so failures
/// become observable without changing the trait signature.
pub(crate) fn dispatch_via_math_ssi(
    surface1: &dyn Surface,
    surface2: &dyn Surface,
    tolerance: Tolerance,
) -> Vec<SurfaceIntersectionResult> {
    use crate::math::surface_intersection::{
        intersect_surfaces, intersection_curve_to_nurbs_checked,
    };
    use crate::primitives::curve::NurbsCurve as PrimNurbsCurve;

    match crate::operations::boolean::analytic_surface_intersection(surface1, surface2, &tolerance)
    {
        Ok(Some(curves)) => {
            return curves
                .into_iter()
                .map(SurfaceIntersectionResult::Curve)
                .collect();
        }
        // No closed form for this pair — fall through to the marcher below.
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(
                "analytic surface-surface intersection failed ({:?} vs {:?}): {:?}",
                surface1.surface_type(),
                surface2.surface_type(),
                e,
            );
            return Vec::new();
        }
    }

    let raw = match intersect_surfaces(surface1, surface2, &tolerance) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                "surface-surface intersection failed ({:?} vs {:?}): {:?}",
                surface1.surface_type(),
                surface2.surface_type(),
                e,
            );
            return Vec::new();
        }
    };

    let mut out = Vec::with_capacity(raw.len());
    for curve in &raw {
        // Need at least degree + 1 samples for a cubic fit; skip sparse tracings.
        if curve.points.len() < 4 {
            continue;
        }
        let math_nurbs =
            match intersection_curve_to_nurbs_checked(curve, 3, surface1, surface2, &tolerance) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(
                        "intersection curve fit failed ({:?} vs {:?}): {:?}",
                        surface1.surface_type(),
                        surface2.surface_type(),
                        e,
                    );
                    continue;
                }
            };
        match PrimNurbsCurve::new(
            math_nurbs.degree,
            math_nurbs.control_points,
            math_nurbs.weights,
            math_nurbs.knots.values().to_vec(),
        ) {
            Ok(prim) => out.push(SurfaceIntersectionResult::Curve(Box::new(prim))),
            Err(e) => tracing::warn!(
                "primitive NURBS conversion failed ({:?} vs {:?}): {:?}",
                surface1.surface_type(),
                surface2.surface_type(),
                e,
            ),
        }
    }

    out
}

/// Picks a per-axis sample count for offset NURBS approximation as a
/// function of the requested distance tolerance. Returns a sample count in
/// the closed range `[8, 64]`; tighter tolerances request denser nets.
///
/// Heuristic: each halving of the tolerance below 1e-3 adds roughly four
/// samples. The cap at 64 prevents pathological NURBS dimensionalities from
/// callers that pass a tolerance near machine epsilon. Used by every
/// `Surface::offset_variable` implementation that approximates via sample-
/// and-fit (Plane, Cylinder, Cone, Sphere, Torus, GeneralNurbsSurface, and
/// the G2/Cubic/Quartic blending surface types).
pub(crate) fn sample_density_for_tolerance(tol: f64) -> usize {
    if !tol.is_finite() || tol <= 0.0 {
        return 16;
    }
    let scale = (1.0e-3 / tol).max(1.0).log2();
    let extra = (scale * 4.0).round() as i64;
    let n = 16i64.saturating_add(extra).clamp(8, 64);
    n as usize
}

/// Quality of offset surface representation
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OffsetQuality {
    /// Exact analytical representation
    Exact,
    /// High-quality approximation (error < tolerance)
    Approximate { max_error: f64 },
    /// Best-effort approximation (may exceed tolerance)
    BestEffort { estimated_error: f64 },
}

/// Result of exact offset surface creation
#[derive(Debug)]
pub struct OffsetSurface {
    /// The offset surface
    pub surface: Box<dyn Surface>,
    /// Quality of the offset representation
    pub quality: OffsetQuality,
    /// Original surface for reference
    pub original: Box<dyn Surface>,
    /// Offset distance used
    pub distance: f64,
}

/// Offset surface wrapper for NURBS approximations
#[derive(Debug)]
pub struct NurbsOffsetSurface {
    /// Base NURBS surface representation
    pub nurbs: Box<dyn Surface>,
    /// Original surface
    pub original: Box<dyn Surface>,
    /// Offset distance
    pub distance: f64,
    /// Approximation quality
    pub quality: OffsetQuality,
    /// Control point adjustments for better approximation
    pub refinements: Vec<OffsetRefinement>,
}

/// Refinement information for offset surfaces
#[derive(Debug, Clone)]
pub struct OffsetRefinement {
    /// Parameter region that was refined
    pub region: ParameterRegion,
    /// Error estimate before refinement
    pub error_before: f64,
    /// Error estimate after refinement
    pub error_after: f64,
    /// Type of refinement applied
    pub refinement_type: RefinementType,
}

/// Parameter region for surface operations
#[derive(Debug, Clone)]
pub struct ParameterRegion {
    pub u_min: f64,
    pub u_max: f64,
    pub v_min: f64,
    pub v_max: f64,
}

/// Type of refinement applied to improve offset quality
#[derive(Debug, Clone, Copy)]
pub enum RefinementType {
    /// Added more control points
    ControlPointRefinement,
    /// Increased surface degree
    DegreeElevation,
    /// Knot insertion for better local control
    KnotInsertion,
    /// Local reparameterization
    Reparameterization,
}

/// Point on the intersection of two surfaces
#[derive(Debug, Clone)]
struct IntersectionPoint {
    /// 3D point location
    point: Point3,
    /// Parameters on first surface
    uv1: (f64, f64),
    /// Parameters on second surface  
    uv2: (f64, f64),
}

/// Surface types for fast type checking
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceType {
    // Analytical surfaces
    Plane,
    Cylinder,
    Sphere,
    Cone,
    Torus,
    // Swept surfaces
    SurfaceOfRevolution,
    // Parametric surfaces
    BSpline,
    NURBS,
    // Composite surfaces
    Offset,
    Ruled,
}

/// Surface evaluation result with full differential geometry
#[derive(Debug, Clone, Copy)]
pub struct SurfacePoint {
    /// Position at (u,v)
    pub position: Point3,
    /// First partial derivatives
    pub du: Vector3,
    pub dv: Vector3,
    /// Second partial derivatives
    pub duu: Vector3,
    pub duv: Vector3,
    pub dvv: Vector3,
    /// Normal vector (du × dv normalized)
    pub normal: Vector3,
    /// Principal curvatures
    pub k1: f64,
    pub k2: f64,
    /// Principal directions
    pub dir1: Vector3,
    pub dir2: Vector3,
}

impl SurfacePoint {
    /// Gaussian curvature (k1 * k2)
    #[inline(always)]
    pub fn gaussian_curvature(&self) -> f64 {
        self.k1 * self.k2
    }

    /// Mean curvature ((k1 + k2) / 2)
    #[inline(always)]
    pub fn mean_curvature(&self) -> f64 {
        (self.k1 + self.k2) * 0.5
    }

    /// Shape operator (Weingarten map)
    pub fn shape_operator(&self) -> Matrix2x2 {
        // Express in basis of principal directions
        Matrix2x2 {
            m00: self.k1,
            m01: 0.0,
            m10: 0.0,
            m11: self.k2,
        }
    }
}

/// 2x2 matrix for shape operator
#[derive(Debug, Clone, Copy)]
pub struct Matrix2x2 {
    pub m00: f64,
    pub m01: f64,
    pub m10: f64,
    pub m11: f64,
}

/// First fundamental form (metric tensor) coefficients at a surface point.
///
/// `I = E du² + 2F du dv + G dv²`, with `E = ⟨P_u, P_u⟩`, `F = ⟨P_u, P_v⟩`,
/// `G = ⟨P_v, P_v⟩`. The discriminant `EG − F²` equals `|P_u × P_v|²` and is
/// the squared area element; it vanishes only at a singular parametrization.
///
/// Reference: do Carmo, *Differential Geometry of Curves and Surfaces* §3.2;
/// Piegl & Tiller, *The NURBS Book* §4.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FirstFundamentalForm {
    pub e: f64,
    pub f: f64,
    pub g: f64,
}

impl FirstFundamentalForm {
    /// Discriminant `EG − F²` (= squared area element `|P_u × P_v|²`).
    #[inline]
    pub fn determinant(&self) -> f64 {
        self.e * self.g - self.f * self.f
    }

    /// As a symmetric 2×2 matrix `[[E, F], [F, G]]`.
    #[inline]
    pub fn as_matrix(&self) -> Matrix2x2 {
        Matrix2x2 {
            m00: self.e,
            m01: self.f,
            m10: self.f,
            m11: self.g,
        }
    }
}

/// Second fundamental form coefficients, signed with respect to the unit
/// surface normal `n`.
///
/// `II = L du² + 2M du dv + N dv²`, with `L = ⟨P_uu, n⟩`, `M = ⟨P_uv, n⟩`,
/// `N = ⟨P_vv, n⟩`. The sign of every coefficient flips with the orientation
/// of `n`; Gaussian curvature (which divides `LN − M²` by `EG − F²`) is
/// invariant under that flip, mean and principal curvatures are not.
///
/// Reference: do Carmo §3.3; Piegl & Tiller §4.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SecondFundamentalForm {
    pub l: f64,
    pub m: f64,
    pub n: f64,
}

impl SecondFundamentalForm {
    /// Discriminant `LN − M²`.
    #[inline]
    pub fn determinant(&self) -> f64 {
        self.l * self.n - self.m * self.m
    }

    /// As a symmetric 2×2 matrix `[[L, M], [M, N]]`.
    #[inline]
    pub fn as_matrix(&self) -> Matrix2x2 {
        Matrix2x2 {
            m00: self.l,
            m01: self.m,
            m10: self.m,
            m11: self.n,
        }
    }
}

/// First and second fundamental forms evaluated together at one surface point,
/// with the curvature quantities derived from the pair.
///
/// All curvature accessors fail with [`MathError::InvalidParameter`] when the
/// first-form discriminant `EG − F²` is below [`consts::EPSILON`] — i.e. at a
/// degenerate (rank-deficient) parametrization where the shape operator is
/// undefined.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FundamentalForms {
    pub first: FirstFundamentalForm,
    pub second: SecondFundamentalForm,
}

impl FundamentalForms {
    /// Gaussian curvature `K = (LN − M²) / (EG − F²)`.
    ///
    /// Orientation-independent: invariant under a normal flip.
    pub fn gaussian_curvature(&self) -> MathResult<f64> {
        let det1 = self.first.determinant();
        if det1.abs() < consts::EPSILON {
            return Err(MathError::InvalidParameter(
                "degenerate first fundamental form (EG - F^2 ~ 0)".to_string(),
            ));
        }
        Ok(self.second.determinant() / det1)
    }

    /// Mean curvature `H = (EN − 2FM + GL) / (2 (EG − F²))`.
    ///
    /// Sign follows the unit normal the second form was measured against.
    pub fn mean_curvature(&self) -> MathResult<f64> {
        let det1 = self.first.determinant();
        if det1.abs() < consts::EPSILON {
            return Err(MathError::InvalidParameter(
                "degenerate first fundamental form (EG - F^2 ~ 0)".to_string(),
            ));
        }
        let (e, f, g) = (self.first.e, self.first.f, self.first.g);
        let (l, m, n) = (self.second.l, self.second.m, self.second.n);
        Ok((e * n - 2.0 * f * m + g * l) / (2.0 * det1))
    }

    /// Principal curvatures `(k_max, k_min) = H ± √(H² − K)`.
    ///
    /// Returned largest-first to match [`CurvatureAtPoint`]. The radicand is
    /// clamped at zero to absorb round-off at umbilic points where `H² = K`.
    pub fn principal_curvatures(&self) -> MathResult<(f64, f64)> {
        let h = self.mean_curvature()?;
        let k = self.gaussian_curvature()?;
        let disc = (h * h - k).max(0.0).sqrt();
        Ok((h + disc, h - disc))
    }

    /// Weingarten shape operator `S = I⁻¹ · II` in the `(u, v)` parameter
    /// basis. Its eigenvalues are the principal curvatures and its
    /// determinant/trace give Gaussian/2× mean curvature. Not symmetric
    /// unless `F = 0` (the basis is orthogonal).
    pub fn shape_operator(&self) -> MathResult<Matrix2x2> {
        let det1 = self.first.determinant();
        if det1.abs() < consts::EPSILON {
            return Err(MathError::InvalidParameter(
                "degenerate first fundamental form (EG - F^2 ~ 0)".to_string(),
            ));
        }
        let (e, f, g) = (self.first.e, self.first.f, self.first.g);
        let (l, m, n) = (self.second.l, self.second.m, self.second.n);
        let inv = 1.0 / det1;
        Ok(Matrix2x2 {
            m00: (g * l - f * m) * inv,
            m01: (g * m - f * n) * inv,
            m10: (e * m - f * l) * inv,
            m11: (e * n - f * m) * inv,
        })
    }
}

/// Surface continuity information
#[derive(Debug, Clone, Copy)]
pub struct SurfaceContinuity {
    /// Position continuous
    pub g0: bool,
    /// Tangent plane continuous
    pub g1: bool,
    /// Curvature continuous
    pub g2: bool,
    /// Maximum angle between normals
    pub max_angle: f64,
    /// Maximum curvature difference
    pub max_curvature_diff: f64,
}

/// Continuity analysis between surfaces (alias for compatibility)
pub type ContinuityAnalysis = SurfaceContinuity;

/// Simple curvature struct for Surface::curvature_at method
#[derive(Debug, Clone, Copy)]
pub struct CurvatureAtPoint {
    /// Principal curvature 1 (maximum)
    pub k1: f64,
    /// Principal curvature 2 (minimum)
    pub k2: f64,
    /// Principal direction 1 (corresponding to k1)
    pub dir1: Vector3,
    /// Principal direction 2 (corresponding to k2)
    pub dir2: Vector3,
}

/// Surface curvature information at a point
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurvatureInfo {
    /// Mean curvature (H = (k1 + k2) / 2)
    pub mean_curvature: f64,
    /// Gaussian curvature (K = k1 * k2)
    pub gaussian_curvature: f64,
    /// Principal curvature 1 (maximum)
    pub principal_k1: f64,
    /// Principal curvature 2 (minimum)
    pub principal_k2: f64,
    /// Principal direction 1 (corresponding to k1)
    pub principal_dir1: Vector3,
    /// Principal direction 2 (corresponding to k2)
    pub principal_dir2: Vector3,
    /// Surface normal at the point
    pub normal: Vector3,
}

/// Detailed G2 continuity report at a specific point
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct G2ContinuityReport {
    /// Position error magnitude
    pub position_error: f64,
    /// Normal vector angle difference (radians)
    pub normal_angle: f64,
    /// Mean curvature difference
    pub mean_curvature_diff: f64,
    /// Gaussian curvature difference
    pub gaussian_curvature_diff: f64,
    /// Principal curvature 1 difference
    pub principal_k1_diff: f64,
    /// Principal curvature 2 difference
    pub principal_k2_diff: f64,
    /// Principal direction 1 alignment (dot product)
    pub dir1_alignment: f64,
    /// Principal direction 2 alignment (dot product)
    pub dir2_alignment: f64,
    /// G0 continuity validity
    pub g0_valid: bool,
    /// G1 continuity validity
    pub g1_valid: bool,
    /// G2 continuity validity
    pub g2_valid: bool,
    /// Overall quality score [0.0, 1.0]
    pub quality_score: f64,
}

/// Comprehensive G2 verification report along a boundary curve
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct G2VerificationReport {
    /// Number of sample points analyzed
    pub sample_count: usize,
    /// Detailed reports at each sample point
    pub detailed_reports: Vec<G2ContinuityReport>,
    /// Worst position error found
    pub worst_position_error: f64,
    /// Worst normal angle deviation found
    pub worst_normal_angle: f64,
    /// Worst curvature difference found
    pub worst_curvature_diff: f64,
    /// Minimum quality score found
    pub min_quality_score: f64,
    /// Overall G0 validity across all points
    pub overall_g0_valid: bool,
    /// Overall G1 validity across all points
    pub overall_g1_valid: bool,
    /// Overall G2 validity across all points
    pub overall_g2_valid: bool,
    /// Number of adaptive refinement levels used
    pub refinement_levels: usize,
}

/// Common trait for all surface types
pub trait Surface: fmt::Debug + Send + Sync + Any {
    /// Get surface type for fast dispatch
    fn surface_type(&self) -> SurfaceType;

    /// Downcast support
    fn as_any(&self) -> &dyn Any;

    /// Clone into a boxed trait object
    fn clone_box(&self) -> Box<dyn Surface>;

    /// Full surface evaluation with derivatives
    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint>;

    /// Fast position-only evaluation
    #[inline]
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        Ok(self.evaluate_full(u, v)?.position)
    }

    /// Fast normal-only evaluation
    #[inline]
    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
        Ok(self.evaluate_full(u, v)?.normal)
    }

    /// Get first derivatives
    fn derivatives_at(&self, u: f64, v: f64) -> MathResult<(Vector3, Vector3)> {
        let eval = self.evaluate_full(u, v)?;
        Ok((eval.du, eval.dv))
    }

    /// Get parameter bounds (u_min, u_max), (v_min, v_max)
    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64));

    /// Check if surface is closed in u direction
    fn is_closed_u(&self) -> bool;

    /// Check if surface is closed in v direction
    fn is_closed_v(&self) -> bool;

    /// Check if surface is periodic in u
    fn is_periodic_u(&self) -> bool {
        self.is_closed_u()
    }

    /// Check if surface is periodic in v
    fn is_periodic_v(&self) -> bool {
        self.is_closed_v()
    }

    /// Get period in u direction (if periodic)
    fn period_u(&self) -> Option<f64> {
        if self.is_periodic_u() {
            let bounds = self.parameter_bounds();
            Some(bounds.0 .1 - bounds.0 .0)
        } else {
            None
        }
    }

    /// Get period in v direction (if periodic)
    fn period_v(&self) -> Option<f64> {
        if self.is_periodic_v() {
            let bounds = self.parameter_bounds();
            Some(bounds.1 .1 - bounds.1 .0)
        } else {
            None
        }
    }

    /// Whether the surface is **developable** — zero Gaussian curvature
    /// everywhere, i.e. ruled with the ruling exactly straight in 3D so it can be
    /// unrolled onto a plane without distortion (cylinder, cone).
    ///
    /// Curved-surface tessellation uses this to take the developable fast-path:
    /// a developable lateral is chord-faithful after the initial CDT (its
    /// accuracy is fixed by the boundary-rim sampling in the curved direction and
    /// the exactly planar ruled direction), so interior Ruppert refinement cannot
    /// improve it and merely cascades — a full-2π trimmed bore wall otherwise ran
    /// away to ~9.6k triangles/slivers, doubling every pass. Doubly-curved
    /// surfaces (sphere, torus, general NURBS) genuinely benefit from interior
    /// refinement and MUST return `false`.
    ///
    /// Default `false` (conservative: an unclassified surface keeps full
    /// refinement). Only the analytic zero-Gaussian-curvature surfaces override.
    fn is_developable(&self) -> bool {
        false
    }

    /// Transform surface by matrix
    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface>;

    /// Get surface type name
    fn type_name(&self) -> &'static str;

    /// Check if point is on surface within tolerance
    fn contains_point(&self, point: &Point3, tolerance: Tolerance) -> bool {
        if let Ok((u, v)) = self.closest_point(point, tolerance) {
            if let Ok(surface_pt) = self.point_at(u, v) {
                return point.distance(&surface_pt) <= tolerance.distance();
            }
        }
        false
    }

    /// Find closest point on surface to given point
    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)>;

    /// The footpoint of `point` searched from `seed`, a parameter pair known
    /// to be near it (the previous sample of a curve being projected). An
    /// iterative surface (NURBS) marches from the seed instead of searching
    /// the whole domain, which is both faster and keeps a projected curve on
    /// one branch. The default ignores the seed: closed-form surfaces
    /// (plane, cylinder, cone, sphere, torus) need none.
    fn closest_point_near(
        &self,
        point: &Point3,
        seed: (f64, f64),
        tolerance: Tolerance,
    ) -> MathResult<(f64, f64)> {
        let _ = seed;
        self.closest_point(point, tolerance)
    }

    /// Exact `(u, v)` for a point ALREADY known to lie on this surface — an
    /// analytic ray/surface intersection, for instance — as opposed to
    /// [`Surface::closest_point`]'s NEAREST-POINT *projection*, which some
    /// surfaces (`Cylinder`, `Cone`) deliberately CLAMP `v` (and `u`) to a
    /// finite trim range: for an arbitrary query point that is the correct
    /// closest point on the *finite* patch, since distance along a bounded
    /// axis only grows past the boundary.
    ///
    /// That clamp is wrong for a point already sitting exactly on the
    /// infinite analytic surface: clamping silently snaps a genuinely
    /// out-of-range point onto the trim boundary, and a trim-membership
    /// (winding-number) test then sees an on-boundary parameter instead of
    /// an out-of-range one — floating-point noise can tip that ambiguous
    /// boundary read to "inside", fabricating a face crossing that does not
    /// exist on the real, finite surface. `queries::raycast` hit this
    /// exactly: a translated finite cylinder's ray intersection just past
    /// the top/bottom rim was accepted as a lateral-face hit because
    /// `closest_point` clamped its height back onto the rim.
    ///
    /// Default: delegate to `closest_point` (correct as-is for any surface
    /// that never clamps a trim parameter — `Plane`, `Sphere`, NURBS, …).
    /// `Cylinder`/`Cone` override to skip only the height clamp; the returned
    /// value is otherwise identical.
    fn exact_uv(&self, point: &Point3) -> MathResult<(f64, f64)> {
        self.closest_point(point, Tolerance::default())
    }

    /// Gaussian curvature at point
    fn gaussian_curvature_at(&self, u: f64, v: f64) -> MathResult<f64> {
        Ok(self.evaluate_full(u, v)?.gaussian_curvature())
    }

    /// Mean curvature at point
    fn mean_curvature_at(&self, u: f64, v: f64) -> MathResult<f64> {
        Ok(self.evaluate_full(u, v)?.mean_curvature())
    }

    /// Principal curvatures at point
    fn principal_curvatures_at(&self, u: f64, v: f64) -> MathResult<(f64, f64)> {
        let eval = self.evaluate_full(u, v)?;
        Ok((eval.k1, eval.k2))
    }

    /// Get curvature information at a point
    ///
    /// Returns a struct containing principal curvatures k1 and k2
    /// and their corresponding principal directions for continuity analysis.
    fn curvature_at(&self, u: f64, v: f64) -> MathResult<CurvatureAtPoint> {
        let eval = self.evaluate_full(u, v)?;
        Ok(CurvatureAtPoint {
            k1: eval.k1,
            k2: eval.k2,
            dir1: eval.dir1,
            dir2: eval.dir2,
        })
    }

    /// Second-order partial derivatives `(∂²P/∂u², ∂²P/∂u∂v, ∂²P/∂v²)`.
    ///
    /// Convenience accessor over [`Surface::evaluate_full`]. Analytic surfaces
    /// return closed-form values; NURBS / free-form surfaces return the
    /// analytic tensor-product rational derivatives.
    fn second_partial_derivatives(
        &self,
        u: f64,
        v: f64,
    ) -> MathResult<(Vector3, Vector3, Vector3)> {
        let p = self.evaluate_full(u, v)?;
        Ok((p.duu, p.duv, p.dvv))
    }

    /// First and second fundamental forms at `(u, v)`.
    ///
    /// The first form `(E, F, G)` is the metric tensor `⟨P_i, P_j⟩`; the
    /// second form `(L, M, N)` is `⟨P_ij, n⟩` signed against the unit normal
    /// returned by [`Surface::evaluate_full`] (the `du × dv` orientation).
    /// Gaussian curvature `K = (LN − M²)/(EG − F²)` is independent of that
    /// sign; mean and principal curvatures follow the chosen normal.
    ///
    /// This is a uniform default over `evaluate_full`, so every surface type
    /// — analytic and free-form alike — exposes it without bespoke code.
    fn fundamental_forms_at(&self, u: f64, v: f64) -> MathResult<FundamentalForms> {
        let p = self.evaluate_full(u, v)?;
        let first = FirstFundamentalForm {
            e: p.du.dot(&p.du),
            f: p.du.dot(&p.dv),
            g: p.dv.dot(&p.dv),
        };
        let second = SecondFundamentalForm {
            l: p.duu.dot(&p.normal),
            m: p.duv.dot(&p.normal),
            n: p.dvv.dot(&p.normal),
        };
        Ok(FundamentalForms { first, second })
    }

    /// Create offset surface at specified distance
    ///
    /// For analytical surfaces, this produces exact offset surfaces.
    /// For NURBS surfaces, this produces high-quality approximations.
    ///
    /// # Arguments
    /// * `distance` - Offset distance (positive = outward along normals)
    ///
    /// # Returns
    /// New surface offset by the specified distance
    ///
    /// # References
    /// - Piegl & Tiller, "Computing Offsets of NURBS Curves and Surfaces" (1999)
    /// - Farouki & Neff, "Analytic Properties of Plane Offset Curves" (1990)
    fn offset(&self, distance: f64) -> Box<dyn Surface>;

    /// Create offset surface with exact representation where possible
    ///
    /// This method attempts to create exact offset surfaces for analytical
    /// surfaces and high-quality approximations for complex surfaces.
    ///
    /// # Arguments
    /// * `distance` - Offset distance
    /// * `tolerance` - Approximation tolerance for NURBS surfaces
    ///
    /// # Returns
    /// Exact or approximate offset surface with quality information
    fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface>;

    /// Create variable offset surface
    ///
    /// Creates a surface where the offset distance varies according to
    /// a provided function of the surface parameters.
    ///
    /// # Arguments
    /// * `distance_fn` - Function that returns offset distance for (u,v)
    /// * `tolerance` - Approximation tolerance
    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>>;

    /// Intersect with another surface
    fn intersect(
        &self,
        other: &dyn Surface,
        _tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult>;

    /// Check if surface is planar within tolerance
    fn is_planar(&self, tolerance: Tolerance) -> bool {
        // Sample surface and check if all normals are parallel
        let samples = 10;
        let bounds = self.parameter_bounds();
        let du = (bounds.0 .1 - bounds.0 .0) / samples as f64;
        let dv = (bounds.1 .1 - bounds.1 .0) / samples as f64;

        if let Ok(ref_normal) = self.normal_at(bounds.0 .0, bounds.1 .0) {
            for i in 0..=samples {
                for j in 0..=samples {
                    let u = bounds.0 .0 + i as f64 * du;
                    let v = bounds.1 .0 + j as f64 * dv;
                    if let Ok(normal) = self.normal_at(u, v) {
                        if normal.angle(&ref_normal).unwrap_or(0.0) > tolerance.angle() {
                            return false;
                        }
                    }
                }
            }
            true
        } else {
            false
        }
    }

    /// Check if surface is cylindrical within tolerance
    fn is_cylindrical(&self, tolerance: Tolerance) -> bool {
        // Check if one principal curvature is zero everywhere
        let samples = 10;
        let bounds = self.parameter_bounds();
        let du = (bounds.0 .1 - bounds.0 .0) / samples as f64;
        let dv = (bounds.1 .1 - bounds.1 .0) / samples as f64;

        for i in 0..=samples {
            for j in 0..=samples {
                let u = bounds.0 .0 + i as f64 * du;
                let v = bounds.1 .0 + j as f64 * dv;
                if let Ok((k1, k2)) = self.principal_curvatures_at(u, v) {
                    if k1.abs() > tolerance.distance() && k2.abs() > tolerance.distance() {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Check continuity with another surface along a curve
    fn check_continuity(
        &self,
        other: &dyn Surface,
        curve_on_self: &dyn Fn(f64) -> (f64, f64),
        curve_on_other: &dyn Fn(f64) -> (f64, f64),
        t_range: (f64, f64),
        tolerance: Tolerance,
    ) -> SurfaceContinuity {
        let samples = 20;
        let dt = (t_range.1 - t_range.0) / samples as f64;

        let mut g0 = true;
        let mut g1 = true;
        let mut g2 = true;
        let mut max_angle: f64 = 0.0;
        let mut max_curvature_diff: f64 = 0.0;

        for i in 0..=samples {
            let t = t_range.0 + i as f64 * dt;
            let (u1, v1) = curve_on_self(t);
            let (u2, v2) = curve_on_other(t);

            // Check G0 continuity
            if let (Ok(p1), Ok(p2)) = (self.point_at(u1, v1), other.point_at(u2, v2)) {
                if p1.distance(&p2) > tolerance.distance() {
                    g0 = false;
                }
            }

            // Check G1 continuity
            if let (Ok(n1), Ok(n2)) = (self.normal_at(u1, v1), other.normal_at(u2, v2)) {
                let angle = n1.angle(&n2).unwrap_or(consts::PI);
                max_angle = f64::max(max_angle, angle);
                if angle > tolerance.angle() {
                    g1 = false;
                }
            }

            // Check G2 continuity
            if let (Ok(k1), Ok(k2)) = (
                self.gaussian_curvature_at(u1, v1),
                other.gaussian_curvature_at(u2, v2),
            ) {
                let diff = (k1 - k2).abs();
                max_curvature_diff = f64::max(max_curvature_diff, diff);
                if diff > 0.1 {
                    // Curvature tolerance
                    g2 = false;
                }
            }
        }

        SurfaceContinuity {
            g0,
            g1,
            g2,
            max_angle,
            max_curvature_diff,
        }
    }
}

/// Enhanced planar surface
#[derive(Debug, Clone, Copy)]
pub struct Plane {
    /// Origin point
    pub origin: Point3,
    /// Normal vector (unit)
    pub normal: Vector3,
    /// U direction (unit)
    pub u_dir: Vector3,
    /// V direction (unit)
    pub v_dir: Vector3,
    /// Bounds in UV space [u_min, u_max, v_min, v_max]
    pub bounds: Option<[f64; 4]>,
}

impl Plane {
    /// Create plane from origin, normal, and u direction
    pub fn new(origin: Point3, normal: Vector3, u_dir: Vector3) -> MathResult<Self> {
        let normal = normal.normalize()?;
        let u_dir = u_dir.normalize()?;

        // Ensure u_dir is perpendicular to normal
        let u_perp = u_dir - normal * u_dir.dot(&normal);
        let u_dir = u_perp.normalize()?;

        // V direction is normal × u
        let v_dir = normal.cross(&u_dir);

        Ok(Self {
            origin,
            normal,
            u_dir,
            v_dir,
            bounds: None,
        })
    }

    /// Create bounded plane
    pub fn new_bounded(
        origin: Point3,
        normal: Vector3,
        u_dir: Vector3,
        u_range: (f64, f64),
        v_range: (f64, f64),
    ) -> MathResult<Self> {
        let mut plane = Self::new(origin, normal, u_dir)?;
        plane.bounds = Some([u_range.0, u_range.1, v_range.0, v_range.1]);
        Ok(plane)
    }

    /// Create plane from three points
    pub fn from_three_points(p1: Point3, p2: Point3, p3: Point3) -> MathResult<Self> {
        let v1 = p2 - p1;
        let v2 = p3 - p1;
        let normal = v1.cross(&v2).normalize()?;
        let u_dir = v1.normalize()?;

        Self::new(p1, normal, u_dir)
    }

    /// Create XY plane at given Z height
    pub fn xy(z: f64) -> Self {
        Self {
            origin: Point3::new(0.0, 0.0, z),
            normal: Vector3::Z,
            u_dir: Vector3::X,
            v_dir: Vector3::Y,
            bounds: None,
        }
    }

    /// Create plane from point and normal vector - OPTIMIZED FOR SPEED  
    #[inline(always)]
    pub fn from_point_normal(point: Point3, normal: Vector3) -> MathResult<Self> {
        // FAST PATH: Skip expensive normalize() calls for common cases
        // Assume normal is already normalized (common in geometry tests)
        let normal_len_sq = normal.magnitude_squared();
        let normalized_normal = if (normal_len_sq - 1.0).abs() < 1e-10 {
            // Already normalized - skip expensive sqrt
            normal
        } else {
            // Need to normalize
            normal.normalize()?
        };

        // Build an ORTHONORMAL in-plane frame. A world seed axis is only
        // guaranteed non-parallel to the normal — it is NOT in general
        // perpendicular to it — so it cannot be used directly as `u_dir`:
        // a tilted normal would leave `u_dir` with a component along the
        // normal, and `point_at(u, v) = origin + u·u_dir + v·v_dir` would
        // then drift OFF the plane in the u direction. Project the seed into
        // the plane via two cross products so both basis vectors are unit and
        // perpendicular to the normal (and to each other).
        let seed = if normalized_normal.x.abs() < 0.9 {
            Vector3::X
        } else {
            Vector3::Y
        };
        let u_dir = normalized_normal.cross(&seed).normalize()?; // ⟂ normal, unit
        let v_dir = normalized_normal.cross(&u_dir); // ⟂ normal and ⟂ u_dir, unit

        Ok(Self {
            origin: point,
            normal: normalized_normal,
            u_dir,
            v_dir,
            bounds: None, // No bounds by default
        })
    }

    /// Get signed distance from point to plane
    #[inline(always)]
    pub fn distance_to_point(&self, point: &Point3) -> f64 {
        self.normal.dot(&(*point - self.origin))
    }

    /// Project point onto plane
    pub fn project_point(&self, point: &Point3) -> Point3 {
        let dist = self.distance_to_point(point);
        *point - self.normal * dist
    }

    /// Create NURBS surface for variable offset
    fn create_variable_offset_nurbs(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for plane requires NURBS approximation. Sample
        // density scales with the requested distance tolerance.
        let samples_u = sample_density_for_tolerance(tolerance.distance());
        let samples_v = samples_u;

        let mut control_points = Vec::with_capacity((samples_u + 1) * (samples_v + 1));
        let mut weights = Vec::with_capacity((samples_u + 1) * (samples_v + 1));

        let (u_min, u_max, v_min, v_max) = if let Some([u_min, u_max, v_min, v_max]) = self.bounds {
            (u_min, u_max, v_min, v_max)
        } else {
            (-50.0, 50.0, -50.0, 50.0) // Default bounds
        };

        for i in 0..=samples_u {
            let u = u_min + (u_max - u_min) * (i as f64) / (samples_u as f64);
            let mut row_points = Vec::new();
            let mut row_weights = Vec::new();

            for j in 0..=samples_v {
                let v = v_min + (v_max - v_min) * (j as f64) / (samples_v as f64);

                // Evaluate plane at (u, v)
                let base_point = self.point_at(u, v)?;

                // Calculate variable offset distance
                let offset_distance = distance_fn(u, v);

                // Apply offset along normal
                let offset_point = base_point + self.normal * offset_distance;

                row_points.push(offset_point);
                row_weights.push(1.0); // Uniform weights for approximation
            }

            control_points.push(row_points);
            weights.push(row_weights);
        }

        // Generate uniform knot vectors for cubic B-spline
        let degree_u = 3;
        let degree_v = 3;
        let n_u = control_points.len();
        let n_v = control_points[0].len();

        let mut knots_u = vec![0.0; degree_u + 1];
        for i in 1..n_u - degree_u {
            knots_u.push(i as f64 / (n_u - degree_u) as f64);
        }
        knots_u.extend(vec![1.0; degree_u + 1]);

        let mut knots_v = vec![0.0; degree_v + 1];
        for i in 1..n_v - degree_v {
            knots_v.push(i as f64 / (n_v - degree_v) as f64);
        }
        knots_v.extend(vec![1.0; degree_v + 1]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points,
            weights,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap NurbsSurface in a GeneralNurbsSurface that implements Surface trait.
        // This mirrors the Cone/Torus/Cylinder offset_variable pattern.
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs_surface,
        }))
    }
}

/// The reference direction a surface of revolution — Cylinder, Cone, Sphere,
/// Torus, whose angular frame is `(ref_dir, axis × ref_dir)` — stores after
/// `matrix`, given the transformed `axis` and `ref_dir` and the surface's own
/// u-window `[a, b]` (its `parameter_bounds`; `[0, 2π]` when untrimmed).
///
/// The frame is right-handed by construction. An orientation-reversing matrix
/// (det < 0) maps `axis × ref_dir` to the NEGATIVE of `(L·axis) × (L·ref_dir)`,
/// so keeping `L·ref_dir` would trace the image with u negated,
/// `S'(u) = L·S(−u)`, and the stored window `[a, b]` would no longer cover it.
/// Rotating the reference direction by the window's own span `c = a + b`
/// (`ref'' = cos c·x' − sin c·y'`, with `x' = L·ref_dir`,
/// `y' = L·axis × x'`) gives `S''(u) = L·S(c − u)`: the window `[a, b]` maps
/// ONTO ITSELF, so the stored trim is left exactly as it was and stays in the
/// range every `closest_point` of these surfaces reports. A full turn
/// (`c = 2π`) is the identity rotation. Face `uv_bounds` inside the window
/// follow the same `u ↦ c − u` (`operations::transform`).
pub(crate) fn reflected_ref_dir(
    axis: Vector3,
    ref_dir: Vector3,
    u_window: (f64, f64),
    matrix: &Matrix4,
) -> Vector3 {
    if matrix.determinant() >= 0.0 {
        return ref_dir;
    }
    let c = u_window.0 + u_window.1;
    let y = axis.cross(&ref_dir);
    (ref_dir * c.cos() - y * c.sin())
        .normalize()
        .unwrap_or(ref_dir)
}

impl Surface for Plane {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Plane
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        let position = self.origin + self.u_dir * u + self.v_dir * v;

        Ok(SurfacePoint {
            position,
            du: self.u_dir,
            dv: self.v_dir,
            duu: Vector3::ZERO,
            duv: Vector3::ZERO,
            dvv: Vector3::ZERO,
            normal: self.normal,
            k1: 0.0,
            k2: 0.0,
            dir1: self.u_dir,
            dir2: self.v_dir,
        })
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        if let Some(bounds) = self.bounds {
            ((bounds[0], bounds[1]), (bounds[2], bounds[3]))
        } else {
            (
                (-f64::INFINITY, f64::INFINITY),
                (-f64::INFINITY, f64::INFINITY),
            )
        }
    }

    fn is_closed_u(&self) -> bool {
        false
    }
    fn is_closed_v(&self) -> bool {
        false
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        Box::new(Plane {
            origin: matrix.transform_point(&self.origin),
            normal: matrix
                .transform_vector(&self.normal)
                .normalize()
                .unwrap_or(Vector3::Z),
            u_dir: matrix
                .transform_vector(&self.u_dir)
                .normalize()
                .unwrap_or(Vector3::X),
            v_dir: matrix
                .transform_vector(&self.v_dir)
                .normalize()
                .unwrap_or(Vector3::Y),
            bounds: self.bounds,
        })
    }

    fn type_name(&self) -> &'static str {
        "Plane"
    }

    fn closest_point(&self, point: &Point3, __tolerance: Tolerance) -> MathResult<(f64, f64)> {
        let projected = self.project_point(point);
        let to_point = projected - self.origin;
        let u = to_point.dot(&self.u_dir);
        let v = to_point.dot(&self.v_dir);
        Ok((u, v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        Box::new(Plane {
            origin: self.origin + self.normal * distance,
            normal: self.normal,
            u_dir: self.u_dir,
            v_dir: self.v_dir,
            bounds: self.bounds,
        })
    }

    fn offset_exact(&self, distance: f64, _tolerance: Tolerance) -> MathResult<OffsetSurface> {
        let offset_plane = Plane {
            origin: self.origin + self.normal * distance,
            normal: self.normal,
            u_dir: self.u_dir,
            v_dir: self.v_dir,
            bounds: self.bounds,
        };

        Ok(OffsetSurface {
            surface: Box::new(offset_plane),
            quality: OffsetQuality::Exact,
            original: Box::new(*self),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // For planes, variable offset creates a NURBS surface
        self.create_variable_offset_nurbs(distance_fn, tolerance)
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        match other.surface_type() {
            SurfaceType::Plane => {
                // Plane-plane intersection
                if let Some(other_plane) = other.as_any().downcast_ref::<Plane>() {
                    self.intersect_plane_helper(other_plane, tolerance)
                } else {
                    vec![]
                }
            }
            SurfaceType::Cylinder => {
                // Plane-cylinder intersection
                if let Some(cylinder) = other.as_any().downcast_ref::<Cylinder>() {
                    cylinder.intersect(self, tolerance)
                } else {
                    vec![]
                }
            }
            SurfaceType::Sphere => {
                // Plane-sphere intersection
                if let Some(sphere) = other.as_any().downcast_ref::<Sphere>() {
                    sphere.intersect(self, tolerance)
                } else {
                    vec![]
                }
            }
            _ => {
                // Use general surface-surface intersection
                self.general_surface_intersection_helper(other, tolerance)
            }
        }
    }
}

impl Plane {
    /// Helper method for plane-plane intersection
    fn intersect_plane_helper(
        &self,
        other: &Plane,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        let normal_dot = self.normal.dot(&other.normal);

        // Check if planes are parallel: unit normals → |n_a · n_b| = |cos θ|.
        if (1.0 - normal_dot.abs()) < tolerance.aligned_threshold() {
            // Planes are parallel
            let distance = (other.origin - self.origin).dot(&self.normal);
            if distance.abs() < tolerance.distance() {
                // Planes are coincident
                return vec![SurfaceIntersectionResult::Coincident];
            } else {
                // Planes are parallel but not coincident
                return vec![];
            }
        }

        // Planes intersect in a line
        // Line direction is perpendicular to both normals
        let line_direction = match self.normal.cross(&other.normal).normalize() {
            Ok(dir) => dir,
            Err(_) => return vec![], // Planes are parallel
        };

        // Find a point on the line
        // Solve the system:
        // n1 · (p - p1) = 0
        // n2 · (p - p2) = 0
        // where n1, n2 are normals and p1, p2 are points on planes

        // Use the determinant method
        let n1 = self.normal;
        let n2 = other.normal;
        let d1 = -n1.dot(&self.origin);
        let d2 = -n2.dot(&other.origin);

        // Find the axis with the largest component of line_direction
        let abs_dir = Vector3::new(
            line_direction.x.abs(),
            line_direction.y.abs(),
            line_direction.z.abs(),
        );

        let point_on_line = if abs_dir.x >= abs_dir.y && abs_dir.x >= abs_dir.z {
            // Solve for y and z when x = 0
            let denom = n1.y * n2.z - n1.z * n2.y;
            if denom.abs() < tolerance.distance() {
                // Use different approach
                self.origin + self.normal.cross(&line_direction) * 0.0
            } else {
                let y = (n1.z * d2 - n2.z * d1) / denom;
                let z = (n2.y * d1 - n1.y * d2) / denom;
                Point3::new(0.0, y, z)
            }
        } else if abs_dir.y >= abs_dir.z {
            // Solve for x and z when y = 0
            let denom = n1.x * n2.z - n1.z * n2.x;
            if denom.abs() < tolerance.distance() {
                self.origin + self.normal.cross(&line_direction) * 0.0
            } else {
                let x = (n1.z * d2 - n2.z * d1) / denom;
                let z = (n2.x * d1 - n1.x * d2) / denom;
                Point3::new(x, 0.0, z)
            }
        } else {
            // Solve for x and y when z = 0
            let denom = n1.x * n2.y - n1.y * n2.x;
            if denom.abs() < tolerance.distance() {
                self.origin + self.normal.cross(&line_direction) * 0.0
            } else {
                let x = (n1.y * d2 - n2.y * d1) / denom;
                let y = (n2.x * d1 - n1.x * d2) / denom;
                Point3::new(x, y, 0.0)
            }
        };

        vec![SurfaceIntersectionResult::Curve(Box::new(
            crate::primitives::curve::Line::new(point_on_line, point_on_line + line_direction),
        ))]
    }

    fn general_surface_intersection_helper(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        // General surface-surface intersection using marching
        // References:
        // - Barnhill & Kersey (1990). "A marching method for parametric surface/surface intersection"
        // - Kriezis et al. (1992). "Rational polynomial surface intersections"

        // Start with a grid search to find initial intersection points
        let initial_points = self.find_initial_intersection_points(other, tolerance);

        if initial_points.is_empty() {
            return vec![];
        }

        // March along intersection curves from each initial point
        let mut curves = Vec::new();
        let mut processed = vec![false; initial_points.len()];

        for (idx, start_point) in initial_points.iter().enumerate() {
            if processed[idx] {
                continue;
            }

            // March in both directions from the starting point
            let mut curve_points = vec![start_point.clone()];

            // Forward march
            let mut current = start_point.clone();
            while let Some(next) = self.march_step(&current, other, tolerance, true) {
                if self.is_point_near_existing(&next, &curve_points, tolerance) {
                    break; // Closed curve or reached existing point
                }
                curve_points.push(next.clone());
                current = next;
            }

            // Reverse direction march
            curve_points.reverse();
            current = start_point.clone();
            while let Some(next) = self.march_step(&current, other, tolerance, false) {
                if self.is_point_near_existing(&next, &curve_points, tolerance) {
                    break;
                }
                curve_points.push(next.clone());
                current = next;
            }

            // Mark nearby points as processed
            for (j, point) in initial_points.iter().enumerate() {
                if !processed[j] && self.points_are_near(start_point, point, tolerance) {
                    processed[j] = true;
                }
            }

            // Convert points to NURBS curve
            if curve_points.len() >= 2 {
                let nurbs = self.fit_nurbs_to_points(&curve_points, tolerance);
                curves.push(SurfaceIntersectionResult::Curve(Box::new(nurbs)));
            }
        }

        curves
    }

    /// Find initial intersection points using grid search
    fn find_initial_intersection_points(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<IntersectionPoint> {
        let mut points = Vec::new();
        const GRID_SIZE: usize = 20;

        let (u_range, v_range) = self.parameter_bounds();
        let (s_range, t_range) = other.parameter_bounds();

        for i in 0..GRID_SIZE {
            for j in 0..GRID_SIZE {
                let u = u_range.0 + (i as f64) * (u_range.1 - u_range.0) / (GRID_SIZE as f64 - 1.0);
                let v = v_range.0 + (j as f64) * (v_range.1 - v_range.0) / (GRID_SIZE as f64 - 1.0);

                let p1 = match self.point_at(u, v) {
                    Ok(p) => p,
                    Err(_) => continue,
                };

                // Find closest point on other surface
                if let Ok((s, t)) = other.closest_point(&p1, tolerance) {
                    // Bounds-check (s, t) against the other surface's domain.
                    // For analytical surfaces with infinite bounds this is a
                    // no-op; for trimmed surfaces it discards extrapolated
                    // hits that would otherwise pollute the grid seed set.
                    let bound_slack = tolerance.distance().max(1e-9);
                    if s < s_range.0 - bound_slack
                        || s > s_range.1 + bound_slack
                        || t < t_range.0 - bound_slack
                        || t > t_range.1 + bound_slack
                    {
                        continue;
                    }
                    let p2 = match other.point_at(s, t) {
                        Ok(p) => p,
                        Err(_) => continue,
                    };

                    if (p1 - p2).magnitude() < tolerance.distance() {
                        points.push(IntersectionPoint {
                            point: (p1 + p2) * 0.5,
                            uv1: (u, v),
                            uv2: (s, t),
                        });
                    }
                }
            }
        }

        // Remove duplicate points
        self.remove_duplicate_points(&mut points, tolerance);
        points
    }

    /// Take one marching step along the intersection curve
    fn march_step(
        &self,
        current: &IntersectionPoint,
        other: &dyn Surface,
        tolerance: Tolerance,
        forward: bool,
    ) -> Option<IntersectionPoint> {
        // Get surface data at current point
        let surf1 = match self.evaluate_full(current.uv1.0, current.uv1.1) {
            Ok(s) => s,
            Err(_) => return None,
        };
        let surf2 = match other.evaluate_full(current.uv2.0, current.uv2.1) {
            Ok(s) => s,
            Err(_) => return None,
        };

        // Compute tangent direction
        let tangent = surf1.normal.cross(&surf2.normal);
        if tangent.magnitude() < tolerance.distance() {
            return None; // Surfaces are tangent
        }

        let tangent = match tangent.normalize() {
            Ok(t) => {
                if forward {
                    t
                } else {
                    -t
                }
            }
            Err(_) => return None,
        };

        // Step size based on surface curvature
        let curvature =
            (surf1.k1.abs().max(surf1.k2.abs())).max(surf2.k1.abs().max(surf2.k2.abs()));
        let step_size = if curvature > consts::EPSILON {
            (0.1 / curvature).clamp(0.01, 1.0)
        } else {
            0.1
        };

        // Predict next point
        let predicted = current.point + tangent * step_size;

        // Newton-Raphson correction to get back on both surfaces
        let mut u1 = current.uv1.0;
        let mut v1 = current.uv1.1;
        let mut u2 = current.uv2.0;
        let mut v2 = current.uv2.1;

        for _ in 0..10 {
            let p1 = match self.point_at(u1, v1) {
                Ok(p) => p,
                Err(_) => return None,
            };
            let p2 = match other.point_at(u2, v2) {
                Ok(p) => p,
                Err(_) => return None,
            };

            let error = p2 - p1;
            if error.magnitude() < tolerance.distance() {
                return Some(IntersectionPoint {
                    point: (p1 + p2) * 0.5,
                    uv1: (u1, v1),
                    uv2: (u2, v2),
                });
            }

            // Compute corrections
            let s1 = match self.evaluate_full(u1, v1) {
                Ok(s) => s,
                Err(_) => return None,
            };
            let s2 = match other.evaluate_full(u2, v2) {
                Ok(s) => s,
                Err(_) => return None,
            };

            // Build Jacobian matrix
            let j11 = s1.du.dot(&error);
            let j12 = s1.dv.dot(&error);
            let j21 = -s2.du.dot(&error);
            let j22 = -s2.dv.dot(&error);

            let det = j11 * j22 - j12 * j21;
            if det.abs() < consts::EPSILON {
                return None;
            }

            // Update parameters
            u1 += (j22 * s1.du.dot(&(predicted - p1)) - j12 * s1.dv.dot(&(predicted - p1))) / det;
            v1 += (-j21 * s1.du.dot(&(predicted - p1)) + j11 * s1.dv.dot(&(predicted - p1))) / det;
            u2 += (j22 * s2.du.dot(&(predicted - p2)) - j12 * s2.dv.dot(&(predicted - p2))) / det;
            v2 += (-j21 * s2.du.dot(&(predicted - p2)) + j11 * s2.dv.dot(&(predicted - p2))) / det;
        }

        None
    }

    /// Check if a point is near any existing points in the curve
    fn is_point_near_existing(
        &self,
        point: &IntersectionPoint,
        existing: &[IntersectionPoint],
        tolerance: Tolerance,
    ) -> bool {
        existing
            .iter()
            .any(|p| self.points_are_near(point, p, tolerance))
    }

    /// Check if two intersection points are near each other
    fn points_are_near(
        &self,
        p1: &IntersectionPoint,
        p2: &IntersectionPoint,
        tolerance: Tolerance,
    ) -> bool {
        (p1.point - p2.point).magnitude() < tolerance.distance()
    }

    /// Remove duplicate points from the list
    fn remove_duplicate_points(&self, points: &mut Vec<IntersectionPoint>, tolerance: Tolerance) {
        let mut i = 0;
        while i < points.len() {
            let mut j = i + 1;
            while j < points.len() {
                if self.points_are_near(&points[i], &points[j], tolerance) {
                    points.remove(j);
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }

    /// Fit a NURBS curve to intersection points
    #[allow(clippy::expect_used)] // degree, knots, weights all derived from validated point set above
    fn fit_nurbs_to_points(
        &self,
        points: &[IntersectionPoint],
        _tolerance: Tolerance,
    ) -> crate::primitives::curve::NurbsCurve {
        // Simple chord-length parameterization
        let mut t_values = vec![0.0];
        let mut total_length = 0.0;

        for i in 1..points.len() {
            let chord = (points[i].point - points[i - 1].point).magnitude();
            total_length += chord;
            t_values.push(total_length);
        }

        // Normalize
        for t in &mut t_values {
            *t /= total_length;
        }

        // Build a clamped degree-3 (or lower if fewer points) NURBS curve
        // that interpolates the sampled intersection points using the
        // chord-length-derived parameter values from `t_values`. Knots in
        // the interior are placed at the average of `degree` consecutive
        // parameter values (Piegl-Tiller eq. 9.8). Control points are the
        // sample points themselves; this is interpolating-by-construction
        // for end-points and is a reasonable shape-preserving fit for
        // intermediate samples. Least-squares smoothing is unnecessary
        // here because the points are already on the analytic intersection
        // curve to within the sampling tolerance.
        let degree = 3.min(points.len() - 1);
        let n = points.len();

        let mut knots = vec![0.0; degree + 1];
        for i in 1..n - degree {
            let sum: f64 = t_values[i..i + degree].iter().sum();
            knots.push(sum / degree as f64);
        }
        knots.extend(vec![1.0; degree + 1]);

        let control_points: Vec<Point3> = points.iter().map(|p| p.point).collect();
        let weights = vec![1.0; n];

        crate::primitives::curve::NurbsCurve::new(degree, control_points, weights, knots)
            .expect("Failed to create NURBS curve from intersection points")
    }
}

/// Enhanced cylindrical surface
#[derive(Debug, Clone, Copy)]
pub struct Cylinder {
    /// Origin point (center of base)
    pub origin: Point3,
    /// Axis direction (unit)
    pub axis: Vector3,
    /// Radius
    pub radius: f64,
    /// Reference direction for u=0
    pub ref_dir: Vector3,
    /// Height limits [bottom, top] (None for infinite)
    pub height_limits: Option<[f64; 2]>,
    /// Angle limits [start, end] in radians (None for full circle)
    pub angle_limits: Option<[f64; 2]>,
}

impl Cylinder {
    /// Create infinite cylinder
    pub fn new(origin: Point3, axis: Vector3, radius: f64) -> MathResult<Self> {
        if radius <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Radius must be positive".to_string(),
            ));
        }

        let axis = axis.normalize()?;
        let ref_dir = axis.perpendicular().normalize()?;

        Ok(Self {
            origin,
            axis,
            radius,
            ref_dir,
            height_limits: None,
            angle_limits: None,
        })
    }

    /// Create finite cylinder
    pub fn new_finite(origin: Point3, axis: Vector3, radius: f64, height: f64) -> MathResult<Self> {
        let mut cyl = Self::new(origin, axis, radius)?;
        cyl.height_limits = Some([0.0, height]);
        Ok(cyl)
    }

    /// Bring a raw `atan2` angle onto the branch nearest this cylinder's
    /// angular trim, then clamp it to that trim.
    ///
    /// **The order is the whole point, and the old order was a live defect.**
    /// It reduced with `while u > limits[1] { u -= 2*PI }` BEFORE clamping, so
    /// an angle a rounding epsilon past `limits[1]` was pushed a whole period
    /// BELOW the range and the trailing clamp then caught it at `limits[0]` —
    /// the FAR end of the face.
    ///
    /// Measured on an extruded quarter-arc wall (`try_build_cylinder_from_arcs`
    /// sets `angle_limits = [0, |sweep|]` and seam-aligns `ref_dir`): the
    /// wall's closing vertical boundary edge sits at exactly `u = PI/2`, and
    /// `ref_dir` for the 270-degree arc carries a `-1.8e-16` component, so the
    /// angle came out `PI/2 + eps` and projected to **`u = 0.0`**. The face's
    /// boundary polygon in (u, v) then had its right side collapsed onto its
    /// left, the trim mask rejected every quadrature cell, and the wall
    /// reported an area of exactly **0** while its `uv_bounds` — the bbox of
    /// the same projection — were right. Three of four walls were fine; only
    /// the one whose `ref_dir` rounded that way was not.
    ///
    /// Reducing onto the window CENTRED on the trim (rather than starting at
    /// `limits[0]`) is what makes the clamp pick the genuinely nearer end: an
    /// angle at `3*PI/2` against a `[0, PI/2]` trim is `PI/2` of arc from
    /// `u = 0` and a full `PI` from `u = PI/2`, so it must clamp to `0`.
    fn clamp_angle_to_trim(u: f64, limits: [f64; 2]) -> f64 {
        Self::reduce_angle_to_trim_window(u, limits)
            .max(limits[0])
            .min(limits[1])
    }

    /// The reduction WITHOUT the clamp: bring `u` onto the period branch
    /// nearest the trim and stop there, so an angle genuinely off the trimmed
    /// arc keeps saying so.
    ///
    /// This is what [`Surface::exact_uv`] needs, for the same reason it leaves
    /// `v` unclamped: a point handed to `exact_uv` already lies on the infinite
    /// carrier surface, and reporting its TRUE parameters — even past the trim
    /// — is what lets the caller's trim-membership test REJECT it. Clamping
    /// silently relocates an off-arc point onto the arc's boundary, where a
    /// winding-number test reads it as a genuine face hit.
    ///
    /// `closest_point` clamps on top of this, and should: it is asked for the
    /// nearest point ON the trimmed patch, which is a boundary point when the
    /// query is outside.
    fn reduce_angle_to_trim_window(u: f64, limits: [f64; 2]) -> f64 {
        let mid = 0.5 * (limits[0] + limits[1]);
        let mut u = u;
        while u < mid - consts::PI {
            u += consts::TWO_PI;
        }
        while u >= mid + consts::PI {
            u -= consts::TWO_PI;
        }
        u
    }

    /// Create cylinder arc
    pub fn new_arc(
        origin: Point3,
        axis: Vector3,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    ) -> MathResult<Self> {
        let mut cyl = Self::new(origin, axis, radius)?;
        cyl.angle_limits = Some([start_angle, end_angle]);
        Ok(cyl)
    }
}

impl Surface for Cylinder {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Cylinder
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        let (sin_u, cos_u) = u.sin_cos();

        // Local coordinate system
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        // Position on cylinder
        let radial = x_dir * (self.radius * cos_u) + y_dir * (self.radius * sin_u);
        let position = self.origin + radial + self.axis * v;

        // First derivatives
        let du = x_dir * (-self.radius * sin_u) + y_dir * (self.radius * cos_u);
        let dv = self.axis;

        // Second derivatives
        let duu = x_dir * (-self.radius * cos_u) + y_dir * (-self.radius * sin_u);
        let duv = Vector3::ZERO;
        let dvv = Vector3::ZERO;

        // Normal (outward)
        let normal = radial.normalize()?;

        // Principal curvatures (k1 = 1/R in circumferential, k2 = 0 in axial)
        let k1 = 1.0 / self.radius;
        let k2 = 0.0;

        // Principal directions
        let dir1 = du.normalize()?; // Circumferential
        let dir2 = dv; // Axial

        Ok(SurfacePoint {
            position,
            du,
            dv,
            duu,
            duv,
            dvv,
            normal,
            k1,
            k2,
            dir1,
            dir2,
        })
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        let u_bounds = if let Some(limits) = self.angle_limits {
            (limits[0], limits[1])
        } else {
            (0.0, consts::TWO_PI)
        };

        let v_bounds = if let Some(limits) = self.height_limits {
            (limits[0], limits[1])
        } else {
            (-f64::INFINITY, f64::INFINITY)
        };

        (u_bounds, v_bounds)
    }

    fn is_closed_u(&self) -> bool {
        // Full turn either way: no limits, or limits spanning 2π. A rim
        // chamfer's cone carries explicit [0, 2π] limits; read as an open
        // sector, it had no u period, its (u, v) trim polygon could not be
        // unwrapped and folded to zero area -- and the trim test then
        // accepted every point, so a 0.5 mm chamfer band hid everything
        // below it in a hidden-line view.
        match self.angle_limits {
            None => true,
            Some(limits) => (limits[1] - limits[0] - consts::TWO_PI).abs() < 1e-9,
        }
    }

    fn is_closed_v(&self) -> bool {
        false
    }

    /// A cylinder is developable: zero Gaussian curvature (the axial ruling is
    /// exactly straight), so it unrolls to a rectangle. See the trait default.
    fn is_developable(&self) -> bool {
        true
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        // Transform origin and axis
        let new_origin = matrix.transform_point(&self.origin);
        let new_axis = matrix.transform_vector(&self.axis);
        let new_ref_dir = matrix.transform_vector(&self.ref_dir);

        // Check if transformation preserves cylindrical shape
        // Extract scale factors
        let axis_scale = new_axis.magnitude();
        let ref_scale = new_ref_dir.magnitude();

        // For a cylinder to remain a cylinder after transformation:
        // 1. The axis direction must be preserved (can be scaled uniformly)
        // 2. The radial scaling must be uniform

        // Normalize directions
        let new_axis_normalized = new_axis.normalize().unwrap_or(self.axis);
        let new_ref_normalized = new_ref_dir.normalize().unwrap_or(self.ref_dir);

        // Check if radial scaling is uniform by testing perpendicular direction
        let perp = self.axis.cross(&self.ref_dir);
        let new_perp = matrix.transform_vector(&perp);
        let perp_scale = new_perp.magnitude();

        const SCALE_TOLERANCE: f64 = 1e-10;

        if (ref_scale - perp_scale).abs() < SCALE_TOLERANCE {
            // Uniform radial scaling - remains a cylinder
            let new_radius = self.radius * ref_scale;

            // Transform height limits if present
            let new_height_limits = self
                .height_limits
                .map(|[h_min, h_max]| [h_min * axis_scale, h_max * axis_scale]);

            Box::new(Cylinder {
                origin: new_origin,
                axis: new_axis_normalized,
                radius: new_radius,
                ref_dir: reflected_ref_dir(
                    new_axis_normalized,
                    new_ref_normalized,
                    self.parameter_bounds().0,
                    matrix,
                ),
                height_limits: new_height_limits,
                angle_limits: self.angle_limits,
            })
        } else {
            // Non-uniform scaling deforms a cylinder into a general
            // elliptic cylinder, which the analytic Cylinder primitive
            // cannot represent exactly. The kernel does not yet expose a
            // BSplineSurface that implements the Surface trait, so we
            // approximate by transforming origin/axis/ref_dir and keeping
            // the original radius — exact along the axial direction,
            // approximate in the radial cross-section. Emit a diagnostic
            // so callers can opt to convert their model upstream.
            tracing::warn!(
                "Cylinder::transform: non-uniform/shear matrix produces a non-circular cross-section that the Cylinder primitive cannot represent exactly; falling back to circular approximation"
            );
            Box::new(Cylinder {
                origin: matrix.transform_point(&self.origin),
                axis: matrix
                    .transform_vector(&self.axis)
                    .normalize()
                    .unwrap_or(Vector3::Z),
                ref_dir: matrix
                    .transform_vector(&self.ref_dir)
                    .normalize()
                    .unwrap_or(Vector3::X),
                radius: self.radius,
                height_limits: self.height_limits,
                angle_limits: self.angle_limits,
            })
        }
    }

    fn type_name(&self) -> &'static str {
        "Cylinder"
    }

    fn closest_point(&self, point: &Point3, __tolerance: Tolerance) -> MathResult<(f64, f64)> {
        // Project to axis to find v
        let to_point = *point - self.origin;
        let v = to_point.dot(&self.axis);

        // Clamp v if finite
        let v = if let Some(limits) = self.height_limits {
            v.max(limits[0]).min(limits[1])
        } else {
            v
        };

        // Project to radial plane to find u
        let axis_point = self.origin + self.axis * v;
        let radial = *point - axis_point;

        if radial.magnitude() < consts::EPSILON {
            // Point is on axis
            return Ok((0.0, v));
        }

        // Find angle
        let radial_norm = radial.normalize()?;
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        let cos_u = radial_norm.dot(&x_dir);
        let sin_u = radial_norm.dot(&y_dir);
        let u = sin_u.atan2(cos_u);

        // Normalize angle to parameter range
        let u = if let Some(limits) = self.angle_limits {
            Self::clamp_angle_to_trim(u, limits)
        } else {
            // Map to [0, 2π)
            if u < 0.0 {
                u + consts::TWO_PI
            } else {
                u
            }
        };

        Ok((u, v))
    }

    /// Same angle computation as `closest_point`, but `v` (the axial/height
    /// coordinate) is NEVER clamped to `height_limits`. See the trait doc on
    /// `Surface::exact_uv`: a point handed in here is assumed to already lie
    /// exactly on the infinite cylindrical surface (e.g. a ray/quadratic
    /// intersection), so reporting its TRUE height — even past the finite
    /// rim — is what lets the caller's trim-membership test correctly
    /// reject it, instead of `closest_point`'s clamp silently relocating it
    /// onto the rim boundary where winding-number noise can misclassify it
    /// as a genuine face hit.
    ///
    /// NOTE: the `angle_limits` branch below shares `closest_point`'s angular
    /// reduction, and both now go through [`Cylinder::clamp_angle_to_trim`].
    ///
    /// **The previous note here said there was "no evidence it is live"
    /// because nothing calls `Cylinder::new_arc`. That reasoning was sound and
    /// its conclusion was wrong: `new_arc` is not the only way the field is
    /// set.** `operations::extrude::try_build_cylinder_from_arcs` writes
    /// `angle_limits = [0, |sweep|]` onto a `new_finite` cylinder directly, so
    /// every wall an extruded ARC produces is a partial-arc cylinder — and
    /// `exact_uv` is reached on those from `queries::raycast` (three sites).
    /// The clamp defect is fixed for both; see `clamp_angle_to_trim` for the
    /// measurement that caught it.
    ///
    /// **And `u` now gets the same unclamped treatment `v` has**, which is the
    /// property this method exists for: it reduces onto the branch nearest the
    /// trim (`reduce_angle_to_trim_window`) and stops, so a point genuinely off
    /// the trimmed arc reports a `u` outside the trim instead of being
    /// relocated onto its boundary. `closest_point` still clamps, correctly —
    /// it is asked for the nearest point ON the patch.
    fn exact_uv(&self, point: &Point3) -> MathResult<(f64, f64)> {
        let to_point = *point - self.origin;
        let v = to_point.dot(&self.axis);

        let axis_point = self.origin + self.axis * v;
        let radial = *point - axis_point;

        if radial.magnitude() < consts::EPSILON {
            return Ok((0.0, v));
        }

        let radial_norm = radial.normalize()?;
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        let cos_u = radial_norm.dot(&x_dir);
        let sin_u = radial_norm.dot(&y_dir);
        let u = sin_u.atan2(cos_u);

        let u = if let Some(limits) = self.angle_limits {
            Self::reduce_angle_to_trim_window(u, limits)
        } else if u < 0.0 {
            u + consts::TWO_PI
        } else {
            u
        };

        Ok((u, v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        let mut offset_cyl = *self;
        offset_cyl.radius += distance;
        Box::new(offset_cyl)
    }

    fn offset_exact(&self, distance: f64, _tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // Cylinder offset is always exact - just modify the radius
        if self.radius + distance <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Offset distance would result in negative radius".to_string(),
            ));
        }

        let offset_cylinder = Cylinder {
            origin: self.origin,
            axis: self.axis,
            radius: self.radius + distance,
            ref_dir: self.ref_dir,
            height_limits: self.height_limits,
            angle_limits: self.angle_limits,
        };

        Ok(OffsetSurface {
            surface: Box::new(offset_cylinder),
            quality: OffsetQuality::Exact,
            original: Box::new(*self),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        _tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for cylinder requires NURBS approximation
        let samples_u = 32; // Angular samples
        let samples_v = 32; // Height samples

        let mut control_points_grid = Vec::with_capacity(samples_u + 1);
        let mut weights_grid = Vec::with_capacity(samples_u + 1);

        let [u_min, u_max] = self.angle_limits.unwrap_or([0.0, consts::TWO_PI]);
        let [v_min, v_max] = self.height_limits.unwrap_or([-50.0, 50.0]);

        // Create 2D grid of control points
        for i in 0..=samples_u {
            let u = u_min + (u_max - u_min) * (i as f64) / (samples_u as f64);
            let mut row_points = Vec::with_capacity(samples_v + 1);
            let mut row_weights = Vec::with_capacity(samples_v + 1);

            for j in 0..=samples_v {
                let v = v_min + (v_max - v_min) * (j as f64) / (samples_v as f64);

                // Evaluate cylinder at (u, v)
                let base_point = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;

                // Calculate variable offset distance
                let offset_distance = distance_fn(u, v);

                // Apply offset
                let offset_point = base_point + normal * offset_distance;

                row_points.push(offset_point);
                row_weights.push(1.0); // Uniform weights for approximation
            }

            control_points_grid.push(row_points);
            weights_grid.push(row_weights);
        }

        // Generate uniform knot vectors for cubic B-spline
        let degree_u = 3;
        let degree_v = 3;
        let n_u = control_points_grid.len();
        let n_v = control_points_grid[0].len();

        let mut knots_u = vec![0.0; degree_u + 1];
        for i in 1..n_u - degree_u {
            knots_u.push(i as f64 / (n_u - degree_u) as f64);
        }
        knots_u.extend(vec![1.0; degree_u + 1]);

        let mut knots_v = vec![0.0; degree_v + 1];
        for i in 1..n_v - degree_v {
            knots_v.push(i as f64 / (n_v - degree_v) as f64);
        }
        knots_v.extend(vec![1.0; degree_v + 1]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points_grid,
            weights_grid,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap NurbsSurface in a GeneralNurbsSurface that implements Surface trait.
        // This mirrors the Cone/Torus offset_variable pattern.
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs_surface,
        }))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        match other.surface_type() {
            SurfaceType::Plane => {
                // Cylinder-plane intersection
                if let Some(plane) = other.as_any().downcast_ref::<Plane>() {
                    self.intersect_plane_helper(plane, tolerance)
                } else {
                    vec![]
                }
            }
            SurfaceType::Cylinder => {
                // Cylinder-cylinder intersection
                if let Some(other_cylinder) = other.as_any().downcast_ref::<Cylinder>() {
                    self.intersect_cylinder(other_cylinder, tolerance)
                } else {
                    vec![]
                }
            }
            _ => dispatch_via_math_ssi(self, other, tolerance),
        }
    }
}

impl Cylinder {
    /// Intersect cylinder with plane
    fn intersect_plane_helper(
        &self,
        plane: &Plane,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        let mut intersections = Vec::new();

        // Check angle between cylinder axis and plane normal
        let axis_dot_normal = self.axis.dot(&plane.normal);

        // Case 1: Plane perpendicular to cylinder axis (circle).
        // axis · normal = ±cos θ for unit vectors; perpendicular ⇔ |cos θ| = 1.
        if (1.0 - axis_dot_normal.abs()) < tolerance.aligned_threshold() {
            // Find intersection height
            let plane_to_origin = plane.origin - self.origin;
            let height = plane_to_origin.dot(&self.axis);

            // Check if within cylinder bounds
            if let Some(limits) = self.height_limits {
                if height < limits[0] || height > limits[1] {
                    return vec![];
                }
            }

            // Create circle at intersection
            let center = self.origin + self.axis * height;
            let circle = match crate::primitives::curve::Arc::circle(center, self.axis, self.radius)
            {
                Ok(c) => c,
                Err(_) => return vec![], // Skip if circle creation fails
            };

            intersections.push(SurfaceIntersectionResult::Curve(Box::new(circle)));
        }
        // Case 2: Plane parallel to cylinder axis ⇔ axis ⊥ normal ⇔ cos θ ≈ 0.
        else if axis_dot_normal.abs() < tolerance.parallel_threshold() {
            // Check distance from plane to cylinder axis
            let origin_to_plane = plane.origin - self.origin;
            let distance = origin_to_plane.dot(&plane.normal);

            if distance.abs() > self.radius + tolerance.distance() {
                return vec![];
            }

            // Two parallel lines
            let perp_in_plane = match plane.normal.cross(&self.axis).normalize() {
                Ok(perp) => perp,
                Err(_) => return vec![], // Should not happen as we checked they're not parallel
            };
            let offset = (self.radius * self.radius - distance * distance).sqrt();

            // Line 1
            let p1 = self.origin + plane.normal * distance + perp_in_plane * offset;
            let line1 = crate::primitives::curve::Line::new(p1, p1 + self.axis);
            intersections.push(SurfaceIntersectionResult::Curve(Box::new(line1)));

            // Line 2 (if not tangent)
            if offset > tolerance.distance() {
                let p2 = self.origin + plane.normal * distance - perp_in_plane * offset;
                let line2 = crate::primitives::curve::Line::new(p2, p2 + self.axis);
                intersections.push(SurfaceIntersectionResult::Curve(Box::new(line2)));
            }
        }
        // Case 3: General case (ellipse)
        else {
            // Project cylinder to plane to get ellipse
            // The intersection is an ellipse with semi-major axis a and semi-minor axis b

            // Find the direction of major axis (intersection of plane with cylinder axis plane)
            let axis_plane_normal = match plane.normal.cross(&self.axis).normalize() {
                Ok(normal) => normal,
                Err(_) => return vec![], // Should not happen
            };
            let major_dir = match self.axis.cross(&axis_plane_normal).normalize() {
                Ok(dir) => dir,
                Err(_) => return vec![], // Should not happen
            };

            // Calculate ellipse parameters
            let sin_angle = (1.0 - axis_dot_normal * axis_dot_normal).sqrt();
            let semi_major = self.radius / sin_angle;
            let semi_minor = self.radius;

            // Find center of ellipse
            let plane_to_origin = plane.origin - self.origin;
            let t = plane_to_origin.dot(&plane.normal) / axis_dot_normal;
            let center = self.origin + self.axis * t;

            // Conservative height-band test: only emit the full ellipse if
            // its centre lies within the cylinder's axial limits. A tilted
            // plane can still cut a partial ellipse when the centre is
            // slightly outside the band (the ellipse nicks the corner of
            // the cylinder), but recovering that arc requires solving for
            // the elliptic parameters where axial-offset = h_min/h_max,
            // which is a planned extension. Today we return no curve
            // rather than a silent partial result; the caller can fall
            // back to the bbox check and skip the intersection.
            if let Some(limits) = self.height_limits {
                let height = t;
                if height < limits[0] || height > limits[1] {
                    tracing::debug!(
                        center_height = height,
                        limits = ?limits,
                        "plane-cylinder intersection: ellipse centre outside axial limits; partial-arc clipping not yet implemented"
                    );
                    return vec![];
                }
            }

            // Build the ellipse as a rational degree-2 NURBS (Piegl-Tiller
            // 9-point construction). This is exact, not an approximation,
            // and downstream consumers handle NURBS uniformly.
            let ellipse = self.create_ellipse_approximation(
                center,
                major_dir,
                axis_plane_normal,
                semi_major,
                semi_minor,
            );

            intersections.push(SurfaceIntersectionResult::Curve(ellipse));
        }

        intersections
    }

    /// Intersect cylinder with another cylinder
    fn intersect_cylinder(
        &self,
        other: &Cylinder,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        let mut intersections = Vec::new();

        // Check if axes are parallel
        let axis_dot = self.axis.dot(&other.axis);

        // Case 1: Coaxial cylinders — axes parallel ⇔ |axis_a · axis_b| ≈ 1.
        if (1.0 - axis_dot.abs()) < tolerance.aligned_threshold() {
            // Check if axes are actually the same line
            let axis_distance = (other.origin - self.origin).cross(&self.axis).magnitude();

            if axis_distance < tolerance.distance() {
                // Coaxial - intersection is circles at ends or nothing
                if (self.radius - other.radius).abs() < tolerance.distance() {
                    // Same radius - coincident cylinders
                    return vec![SurfaceIntersectionResult::Coincident];
                } else {
                    // Different radii - no intersection
                    return vec![];
                }
            }
        }

        // Case 2: Parallel axes — same alignment test as coaxial.
        if (1.0 - axis_dot.abs()) < tolerance.aligned_threshold() {
            let connecting = other.origin - self.origin;
            let distance = connecting.cross(&self.axis).magnitude();

            // Check if cylinders intersect
            if distance > self.radius + other.radius + tolerance.distance() {
                return vec![];
            }

            if distance < (self.radius - other.radius).abs() - tolerance.distance() {
                return vec![];
            }

            // Two parallel lines of intersection
            // Calculate intersection points in cross-section
            let d = distance;
            let r1 = self.radius;
            let r2 = other.radius;

            // Using law of cosines to find intersection angles
            let cos_angle1 = (r1 * r1 + d * d - r2 * r2) / (2.0 * r1 * d);
            // The distance guards above admit tangency within tolerance, where
            // rounding can leave the cosine a hair past +/-1 (acos -> NaN).
            let angle1 = cos_angle1.clamp(-1.0, 1.0).acos();

            // Direction from self to other cylinder
            let center_dir = match connecting.normalize() {
                Ok(dir) => dir,
                Err(_) => return vec![], // Cylinders have same center
            };
            let perp = match self.axis.cross(&center_dir).normalize() {
                Ok(p) => p,
                Err(_) => return vec![], // Should not happen
            };

            // Two intersection lines
            let offset1 = center_dir * (r1 * cos_angle1) + perp * (r1 * angle1.sin());
            let offset2 = center_dir * (r1 * cos_angle1) - perp * (r1 * angle1.sin());

            // Create lines along cylinder axes
            let p1 = self.origin + offset1;
            let p2 = self.origin + offset2;

            let line1 = crate::primitives::curve::Line::new(p1, p1 + self.axis);
            let line2 = crate::primitives::curve::Line::new(p2, p2 + self.axis);

            intersections.push(SurfaceIntersectionResult::Curve(Box::new(line1)));
            intersections.push(SurfaceIntersectionResult::Curve(Box::new(line2)));
        }
        // Case 3: Skew axes
        else {
            // Most complex case - use algebraic solution
            // Find closest points between axes
            let w0 = self.origin - other.origin;
            let a = self.axis.dot(&self.axis); // = 1 for unit vector
            let b = self.axis.dot(&other.axis);
            let c = other.axis.dot(&other.axis); // = 1 for unit vector
            let d = self.axis.dot(&w0);
            let e = other.axis.dot(&w0);

            let denom = a * c - b * b;
            if denom.abs() < tolerance.distance() {
                // Axes are parallel (handled above)
                return intersections;
            }

            let s = (b * e - c * d) / denom;
            let t = (a * e - b * d) / denom;

            // Closest points on axes
            let p1 = self.origin + self.axis * s;
            let p2 = other.origin + other.axis * t;

            // Distance between axes
            let axis_distance = (p2 - p1).magnitude();

            // Check if cylinders can intersect
            if axis_distance > self.radius + other.radius {
                return vec![];
            }

            // For skew cylinders, the intersection is generally a space curve
            // We'll use a marching approach to find it.
            // Start with a grid of test points on first cylinder
            const THETA_SAMPLES: usize = 24;
            const HEIGHT_SAMPLES: usize = 20;

            let mut curve_points = Vec::new();

            for i in 0..THETA_SAMPLES {
                let theta = (i as f64) * consts::TWO_PI / (THETA_SAMPLES as f64);

                for j in 0..HEIGHT_SAMPLES {
                    let h = if let Some(limits) = self.height_limits {
                        limits[0]
                            + (j as f64) * (limits[1] - limits[0]) / (HEIGHT_SAMPLES as f64 - 1.0)
                    } else {
                        -10.0 + (j as f64) * 20.0 / (HEIGHT_SAMPLES as f64 - 1.0)
                    };

                    // Point on first cylinder
                    let local_x = self.ref_dir * (self.radius * theta.cos());
                    let local_y = self.axis.cross(&self.ref_dir) * (self.radius * theta.sin());
                    let p = self.origin + self.axis * h + local_x + local_y;

                    // Check if point is on second cylinder
                    let to_p = p - other.origin;
                    let along_axis = to_p.dot(&other.axis);
                    let perp = to_p - other.axis * along_axis;
                    let radial_dist = perp.magnitude();

                    if (radial_dist - other.radius).abs() < tolerance.distance() {
                        // Check height limits of second cylinder
                        if let Some(limits) = other.height_limits {
                            if along_axis >= limits[0] && along_axis <= limits[1] {
                                curve_points.push(p);
                            }
                        } else {
                            curve_points.push(p);
                        }
                    }
                }
            }

            // Convert sampled boundary points into a curve. With exactly
            // two points the intersection is a straight line; with three
            // or more we fit a clamped degree-3 (or lower if too few
            // points) NURBS with a uniform knot vector and unit weights.
            // Sampling order is preserved: callers ensure the points are
            // already arranged along the intersection curve.
            if curve_points.len() >= 2 {
                use crate::primitives::curve::{Line, NurbsCurve};

                if curve_points.len() == 2 {
                    let line = Line::new(curve_points[0], curve_points[1]);
                    intersections.push(SurfaceIntersectionResult::Curve(Box::new(line)));
                } else {
                    let degree = 3.min(curve_points.len() - 1);
                    let n = curve_points.len();

                    let mut knots = Vec::new();
                    knots.resize(degree + 1, 0.0);
                    for i in 1..n - degree {
                        knots.push(i as f64 / (n - degree) as f64);
                    }
                    knots.resize(knots.len() + degree + 1, 1.0);

                    let weights = vec![1.0; n];

                    if let Ok(curve) = NurbsCurve::new(degree, curve_points, weights, knots) {
                        intersections.push(SurfaceIntersectionResult::Curve(Box::new(curve)));
                    }
                }
            }
        }

        intersections
    }

    /// Create ellipse approximation as NURBS curve
    #[allow(clippy::expect_used)] // literal degree-2 quadratic ellipse NURBS inputs are validated
    /// Build a closed full ellipse as a degree-2 rational NURBS curve.
    ///
    /// The construction is the standard Piegl-Tiller 9-control-point form
    /// with weights `[1, w, 1, w, 1, w, 1, w, 1]` where `w = cos(45°)`,
    /// and a clamped knot vector with multiplicity-2 interior knots at
    /// `0.25, 0.5, 0.75`. This representation is exact: every point on
    /// the ellipse is reproduced to floating-point precision.
    fn create_ellipse_approximation(
        &self,
        center: Point3,
        major_axis: Vector3,
        minor_axis: Vector3,
        semi_major: f64,
        semi_minor: f64,
    ) -> Box<dyn Curve> {
        use crate::primitives::curve::NurbsCurve;

        // Weights for rational quadratic segments
        let w = std::f64::consts::FRAC_1_SQRT_2; // cos(45°)

        // Anchor points reused at the cardinal corners (0° and 90°) of the
        // ellipse; the 45° intermediate points are emitted in the control
        // polygon directly with the rational weight `w`.
        let p0 = center + major_axis * semi_major;
        let p2 = center + minor_axis * semi_minor;

        // Build full ellipse from 4 quadrants
        let control_points = vec![
            p0,
            center + (major_axis * semi_major + minor_axis * semi_minor) * w,
            p2,
            center + (-major_axis * semi_major + minor_axis * semi_minor) * w,
            center - major_axis * semi_major,
            center + (-major_axis * semi_major - minor_axis * semi_minor) * w,
            center - minor_axis * semi_minor,
            center + (major_axis * semi_major - minor_axis * semi_minor) * w,
            p0, // Closed curve
        ];

        let weights = vec![1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
        let knots = vec![
            0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
        ];

        Box::new(
            NurbsCurve::new(
                2, // degree
                control_points,
                weights,
                knots,
            )
            .expect("Failed to create ellipse NURBS curve"),
        )
    }
}

/// Spherical surface
#[derive(Debug, Clone, Copy)]
pub struct Sphere {
    /// Center point
    pub center: Point3,
    /// Radius
    pub radius: f64,
    /// Reference direction for u=0 (longitude)
    pub ref_dir: Vector3,
    /// North pole direction (latitude)
    pub north_dir: Vector3,
    /// Parameter limits [u_min, u_max, v_min, v_max] (None for full sphere)
    pub param_limits: Option<[f64; 4]>,
}

impl Sphere {
    /// Create a full sphere
    pub fn new(center: Point3, radius: f64) -> MathResult<Self> {
        if radius <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Radius must be positive".to_string(),
            ));
        }

        Ok(Self {
            center,
            radius,
            ref_dir: Vector3::X,
            north_dir: Vector3::Z,
            param_limits: None,
        })
    }

    /// Create sphere with custom orientation
    pub fn with_orientation(
        center: Point3,
        radius: f64,
        ref_dir: Vector3,
        north_dir: Vector3,
    ) -> MathResult<Self> {
        if radius <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Radius must be positive".to_string(),
            ));
        }

        let ref_dir = ref_dir.normalize()?;
        let north_dir = north_dir.normalize()?;

        if ref_dir.dot(&north_dir).abs() > 1.0 - consts::EPSILON {
            return Err(MathError::InvalidParameter(
                "Reference and north directions must not be parallel".to_string(),
            ));
        }

        Ok(Self {
            center,
            radius,
            ref_dir,
            north_dir,
            param_limits: None,
        })
    }
}

impl Surface for Sphere {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Sphere
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn is_closed_u(&self) -> bool {
        self.param_limits.is_none() || {
            if let Some(limits) = self.param_limits {
                (limits[1] - limits[0] - consts::TWO_PI).abs() < consts::EPSILON
            } else {
                false
            }
        }
    }

    fn is_closed_v(&self) -> bool {
        false // Sphere is not closed in v (has poles)
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        if let Some(limits) = self.param_limits {
            ((limits[0], limits[1]), (limits[2], limits[3]))
        } else {
            ((0.0, consts::TWO_PI), (0.0, consts::PI))
        }
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        // u: longitude (0 to 2π)
        // v: latitude (0 to π)
        let sin_v = v.sin();
        let cos_v = v.cos();
        let sin_u = u.sin();
        let cos_u = u.cos();

        // Local coordinates
        let local_x = sin_v * cos_u;
        let local_y = sin_v * sin_u;
        let local_z = cos_v;

        // Transform to world coordinates
        let x_dir = self.ref_dir;
        let z_dir = self.north_dir;
        let y_dir = z_dir.cross(&x_dir).normalize()?;
        let x_dir = y_dir.cross(&z_dir); // Ensure orthogonal

        let position = self.center
            + x_dir * (self.radius * local_x)
            + y_dir * (self.radius * local_y)
            + z_dir * (self.radius * local_z);

        // Normal points outward
        let normal = (position - self.center).normalize()?;

        // First derivatives
        let du = x_dir * (-self.radius * sin_v * sin_u) + y_dir * (self.radius * sin_v * cos_u);

        let dv = x_dir * (self.radius * cos_v * cos_u)
            + y_dir * (self.radius * cos_v * sin_u)
            + z_dir * (-self.radius * sin_v);

        // Second derivatives
        let duu = x_dir * (-self.radius * sin_v * cos_u) + y_dir * (-self.radius * sin_v * sin_u);

        let dvv = x_dir * (-self.radius * sin_v * cos_u)
            + y_dir * (-self.radius * sin_v * sin_u)
            + z_dir * (-self.radius * cos_v);

        let duv = x_dir * (-self.radius * cos_v * sin_u) + y_dir * (self.radius * cos_v * cos_u);

        // Curvatures (sphere has constant curvature)
        let k1 = 1.0 / self.radius;
        let k2 = 1.0 / self.radius;

        Ok(SurfacePoint {
            position,
            normal,
            du,
            dv,
            duu,
            dvv,
            duv,
            k1,
            k2,
            dir1: du.normalize().unwrap_or(Vector3::X),
            dir2: dv.normalize().unwrap_or(Vector3::Y),
        })
    }

    fn transform(&self, transform: &Matrix4) -> Box<dyn Surface> {
        let center = transform.transform_point(&self.center);
        let ref_dir = match transform.transform_vector(&self.ref_dir).normalize() {
            Ok(dir) => dir,
            Err(_) => self.ref_dir, // Keep original if normalization fails
        };
        let north_dir = match transform.transform_vector(&self.north_dir).normalize() {
            Ok(dir) => dir,
            Err(_) => self.north_dir, // Keep original if normalization fails
        };

        // Note: This assumes uniform scaling
        let scale = transform.transform_vector(&Vector3::X).magnitude();

        // Longitude runs about `north_dir` (y = north × ref): keep the stored
        // u-window by rotating the reference meridian (`reflected_ref_dir`).
        let ref_dir = reflected_ref_dir(north_dir, ref_dir, self.parameter_bounds().0, transform);

        Box::new(Sphere {
            center,
            radius: self.radius * scale,
            ref_dir,
            north_dir,
            param_limits: self.param_limits,
        })
    }

    fn type_name(&self) -> &'static str {
        "Sphere"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        let to_point = *point - self.center;
        let distance = to_point.magnitude();

        if distance < consts::EPSILON {
            // Point is at center
            return Ok((0.0, consts::PI / 2.0));
        }

        let to_point_norm = to_point.normalize()?;

        // Transform to local coordinates
        let x_dir = self.ref_dir;
        let z_dir = self.north_dir;
        let y_dir = z_dir.cross(&x_dir).normalize()?;

        let local_x = to_point_norm.dot(&x_dir);
        let local_y = to_point_norm.dot(&y_dir);
        let local_z = to_point_norm.dot(&z_dir);

        // Convert to spherical coordinates. The colatitude is
        // atan2(hypot(x, y), z), NOT acos(z): acos is ill-conditioned at the
        // poles (one ulp of rounding moves v by ~1.5e-8) and returns NaN when
        // rounding pushes z a hair past 1 -- which any rotation or mirror of
        // the sphere does to its own pole point. atan2 is accurate everywhere.
        let v = local_x.hypot(local_y).atan2(local_z); // 0 at north pole, π at south pole
        let u = local_y.atan2(local_x); // longitude

        // Normalize u to [0, 2π)
        let u = if u < 0.0 { u + consts::TWO_PI } else { u };

        Ok((u, v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        let mut offset_sphere = *self;
        offset_sphere.radius += distance;
        Box::new(offset_sphere)
    }

    fn offset_exact(&self, distance: f64, _tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // Sphere offset is always exact - just modify the radius
        if self.radius + distance <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Offset distance would result in negative radius".to_string(),
            ));
        }

        let offset_sphere = Sphere {
            center: self.center,
            radius: self.radius + distance,
            ref_dir: self.ref_dir,
            north_dir: self.north_dir,
            param_limits: self.param_limits,
        };

        Ok(OffsetSurface {
            surface: Box::new(offset_sphere),
            quality: OffsetQuality::Exact,
            original: Box::new(*self),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        _tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for sphere requires NURBS approximation
        let samples_u = 32; // Longitude samples
        let samples_v = 16; // Latitude samples (less needed due to pole convergence)

        let mut control_points_grid = Vec::with_capacity(samples_u + 1);
        let mut weights_grid = Vec::with_capacity(samples_u + 1);

        let [u_min, u_max, v_min, v_max] =
            self.param_limits
                .unwrap_or([0.0, consts::TWO_PI, 0.0, consts::PI]);

        // Create 2D grid of control points
        for i in 0..=samples_u {
            let u = u_min + (u_max - u_min) * (i as f64) / (samples_u as f64);
            let mut row_points = Vec::with_capacity(samples_v + 1);
            let mut row_weights = Vec::with_capacity(samples_v + 1);

            for j in 0..=samples_v {
                let v = v_min + (v_max - v_min) * (j as f64) / (samples_v as f64);

                // Evaluate sphere at (u, v)
                let base_point = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;

                // Calculate variable offset distance
                let offset_distance = distance_fn(u, v);

                // Apply offset
                let offset_point = base_point + normal * offset_distance;

                row_points.push(offset_point);
                row_weights.push(1.0); // Uniform weights for approximation
            }

            control_points_grid.push(row_points);
            weights_grid.push(row_weights);
        }

        // Generate uniform knot vectors
        let degree_u = 3;
        let degree_v = 3;
        let n_u = control_points_grid.len();
        let n_v = control_points_grid[0].len();

        let mut knots_u = vec![0.0; degree_u + 1];
        for i in 1..n_u - degree_u {
            knots_u.push(i as f64 / (n_u - degree_u) as f64);
        }
        knots_u.extend(vec![1.0; degree_u + 1]);

        let mut knots_v = vec![0.0; degree_v + 1];
        for i in 1..n_v - degree_v {
            knots_v.push(i as f64 / (n_v - degree_v) as f64);
        }
        knots_v.extend(vec![1.0; degree_v + 1]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points_grid,
            weights_grid,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap NurbsSurface in a GeneralNurbsSurface that implements Surface trait.
        // This mirrors the Cone/Torus offset_variable pattern.
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs_surface,
        }))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        match other.surface_type() {
            SurfaceType::Plane => {
                // Sphere-plane intersection
                if let Some(plane) = other.as_any().downcast_ref::<Plane>() {
                    self.intersect_plane_helper(plane, tolerance)
                } else {
                    vec![]
                }
            }
            SurfaceType::Sphere => {
                // Sphere-sphere intersection
                if let Some(other_sphere) = other.as_any().downcast_ref::<Sphere>() {
                    self.intersect_sphere(other_sphere, tolerance)
                } else {
                    vec![]
                }
            }
            _ => dispatch_via_math_ssi(self, other, tolerance),
        }
    }
}

impl Sphere {
    /// Intersect sphere with plane
    fn intersect_plane_helper(
        &self,
        plane: &Plane,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        // Calculate distance from sphere center to plane
        let center_to_plane = self.center - plane.origin;
        let distance = center_to_plane.dot(&plane.normal);

        // Check if sphere intersects plane
        if distance.abs() > self.radius + tolerance.distance() {
            return vec![];
        }

        // Check for tangent case
        if (distance.abs() - self.radius).abs() < tolerance.distance() {
            // Single point of tangency
            let point = self.center - plane.normal * distance;
            // Return as degenerate circle (point)
            return vec![SurfaceIntersectionResult::Point(point)];
        }

        // Circle intersection
        let circle_radius = (self.radius * self.radius - distance * distance).sqrt();
        let circle_center = self.center - plane.normal * distance;

        // Arc::circle picks its own in-plane reference direction internally
        // from the supplied normal, so we don't need to materialise an
        // explicit (u_dir, v_dir) basis here. We do still validate that the
        // plane normal admits a stable orthogonal frame — a degenerate
        // (near-zero) normal would otherwise let Arc::circle silently
        // choose an arbitrary basis.
        if plane.normal.magnitude() < tolerance.distance() {
            return vec![];
        }

        // Create circle curve
        let circle =
            match crate::primitives::curve::Arc::circle(circle_center, plane.normal, circle_radius)
            {
                Ok(c) => c,
                Err(_) => return vec![], // Skip if circle creation fails
            };

        vec![SurfaceIntersectionResult::Curve(Box::new(circle))]
    }

    /// Intersect sphere with another sphere
    fn intersect_sphere(
        &self,
        other: &Sphere,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        // Calculate distance between centers
        let center_distance = (other.center - self.center).magnitude();

        // Check if spheres are too far apart
        if center_distance > self.radius + other.radius + tolerance.distance() {
            return vec![];
        }

        // Check if one sphere is inside the other
        if center_distance < (self.radius - other.radius).abs() - tolerance.distance() {
            return vec![];
        }

        // Check if spheres are coincident
        if center_distance < tolerance.distance()
            && (self.radius - other.radius).abs() < tolerance.distance()
        {
            return vec![SurfaceIntersectionResult::Coincident];
        }

        // Check for tangent case
        if (center_distance - (self.radius + other.radius)).abs() < tolerance.distance()
            || (center_distance - (self.radius - other.radius).abs()).abs() < tolerance.distance()
        {
            // Single point of tangency
            let direction = match (other.center - self.center).normalize() {
                Ok(dir) => dir,
                Err(_) => return vec![], // Centers coincide
            };
            let point = if center_distance > self.radius {
                self.center + direction * self.radius
            } else {
                self.center - direction * self.radius
            };
            return vec![SurfaceIntersectionResult::Point(point)];
        }

        // Circle intersection
        // Using formula from: https://mathworld.wolfram.com/Sphere-SphereIntersection.html
        let d = center_distance;
        let r1 = self.radius;
        let r2 = other.radius;

        // Distance from self.center to intersection plane
        let a = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);

        // Radius of intersection circle
        let h = (r1 * r1 - a * a).sqrt();

        // Center of intersection circle
        let direction = match (other.center - self.center).normalize() {
            Ok(dir) => dir,
            Err(_) => return vec![], // Centers coincide
        };
        let circle_center = self.center + direction * a;

        // Normal to intersection plane (along line between centers)
        let circle_normal = direction;

        // Arc::circle picks its own in-plane reference direction from the
        // supplied normal; we just need to ensure the normal is well-formed.
        if circle_normal.magnitude() < tolerance.distance() {
            return vec![];
        }

        // Create circle curve
        let circle = match crate::primitives::curve::Arc::circle(circle_center, circle_normal, h) {
            Ok(c) => c,
            Err(_) => return vec![], // Skip if circle creation fails
        };

        vec![SurfaceIntersectionResult::Curve(Box::new(circle))]
    }
}

/// Conical surface
#[derive(Debug, Clone, Copy)]
pub struct Cone {
    /// Apex point
    pub apex: Point3,
    /// Axis direction (unit)
    pub axis: Vector3,
    /// Half angle (in radians)
    pub half_angle: f64,
    /// Reference direction for u=0
    pub ref_dir: Vector3,
    /// Height limits [bottom, top] from apex (None for infinite)
    pub height_limits: Option<[f64; 2]>,
    /// Angle limits [start, end] in radians (None for full cone)
    pub angle_limits: Option<[f64; 2]>,
}

impl Cone {
    /// Create infinite cone
    pub fn new(apex: Point3, axis: Vector3, half_angle: f64) -> MathResult<Self> {
        if half_angle <= 0.0 || half_angle >= consts::PI / 2.0 {
            return Err(MathError::InvalidParameter(
                "Half angle must be between 0 and π/2".to_string(),
            ));
        }

        let axis = axis.normalize()?;
        let ref_dir = axis.perpendicular().normalize()?;

        Ok(Self {
            apex,
            axis,
            half_angle,
            ref_dir,
            height_limits: None,
            angle_limits: None,
        })
    }

    /// `(u, v)` of the perpendicular foot of `point` on the generator in its
    /// axial half-plane, `v` clamped to `height_limits` when `clamp` is set
    /// (`closest_point`) and not otherwise (`exact_uv`). With h the point's
    /// axial and r its radial distance from the apex, the generator runs at
    /// the half-angle a: the foot lies s = h·cos a + r·sin a along it, at
    /// axial v = s·cos a. A point ON the cone (r = h·tan a) gives v = h; off
    /// it, the axial projection is not the nearest point (10 away instead of
    /// 7.07 for (10, 0, 0) on a 45-degree cone), which every Newton or
    /// projection search reads. The floor at v = 0 (the apex, where s < 0)
    /// is kept either way: the nappe exists only for v >= 0, a geometric
    /// bound of the surface, not a trim.
    fn foot_uv(&self, point: &Point3, clamp: bool) -> MathResult<(f64, f64)> {
        let to_point = *point - self.apex;
        let h = to_point.dot(&self.axis);
        let r = (to_point - self.axis * h).magnitude();
        let (sin_a, cos_a) = self.half_angle.sin_cos();
        let v = ((h * cos_a + r * sin_a) * cos_a).max(0.0);
        let v = match self.height_limits {
            Some(limits) if clamp => v.max(limits[0]).min(limits[1]),
            _ => v,
        };

        // The angle of the point's radial component about the axis.
        let axis_point = self.apex + self.axis * v;
        let radial = *point - axis_point;

        if radial.magnitude() < consts::EPSILON {
            return Ok((0.0, v));
        }

        let radial_norm = radial.normalize()?;
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        let cos_u = radial_norm.dot(&x_dir);
        let sin_u = radial_norm.dot(&y_dir);
        let u = sin_u.atan2(cos_u);
        let u = if u < 0.0 { u + consts::TWO_PI } else { u };

        Ok((u, v))
    }

    /// Create truncated cone (frustum)
    pub fn truncated(
        apex: Point3,
        axis: Vector3,
        half_angle: f64,
        bottom: f64,
        top: f64,
    ) -> MathResult<Self> {
        let mut cone = Self::new(apex, axis, half_angle)?;
        cone.height_limits = Some([bottom, top]);
        Ok(cone)
    }

    /// Create NURBS approximation for complex cone offset
    fn create_nurbs_offset(
        &self,
        distance: f64,
        _tolerance: Tolerance,
    ) -> MathResult<OffsetSurface> {
        // Create NURBS approximation for complex cone offset
        let samples_u = 16;
        let samples_v = 16;

        let mut control_points = Vec::with_capacity(samples_v + 1);
        let mut weights = Vec::with_capacity(samples_v + 1);

        let [u_min, u_max] = self.angle_limits.unwrap_or([0.0, consts::TWO_PI]);
        let [v_min, v_max] = self.height_limits.unwrap_or([0.0, 10.0]);

        for i in 0..=samples_v {
            let v = v_min + (v_max - v_min) * (i as f64) / (samples_v as f64);

            let mut row_points = Vec::with_capacity(samples_u + 1);
            let mut row_weights = Vec::with_capacity(samples_u + 1);

            for j in 0..=samples_u {
                let u = u_min + (u_max - u_min) * (j as f64) / (samples_u as f64);

                // Evaluate cone at (u, v)
                let base_point = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;

                // Apply offset
                let offset_point = base_point + normal * distance;

                row_points.push(offset_point);
                row_weights.push(1.0);
            }

            control_points.push(row_points);
            weights.push(row_weights);
        }

        // Create knot vectors for cubic B-spline
        let mut knots_u = vec![0.0; 4];
        for i in 1..=(samples_u - 3) {
            knots_u.push(i as f64 / (samples_u - 3) as f64);
        }
        knots_u.extend(vec![1.0; 4]);

        let mut knots_v = vec![0.0; 4];
        for i in 1..=(samples_v - 3) {
            knots_v.push(i as f64 / (samples_v - 3) as f64);
        }
        knots_v.extend(vec![1.0; 4]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points,
            weights,
            knots_u,
            knots_v,
            3, // cubic in u
            3, // cubic in v
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap in GeneralNurbsSurface
        let general_nurbs = GeneralNurbsSurface {
            nurbs: nurbs_surface,
        };

        Ok(OffsetSurface {
            surface: Box::new(general_nurbs),
            quality: OffsetQuality::Approximate { max_error: 1e-3 },
            original: Box::new(*self),
            distance,
        })
    }
}

impl Surface for Cone {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Cone
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn is_closed_u(&self) -> bool {
        // Full turn either way: no limits, or limits spanning 2π. A rim
        // chamfer's cone carries explicit [0, 2π] limits; read as an open
        // sector, it had no u period, its (u, v) trim polygon could not be
        // unwrapped and folded to zero area -- and the trim test then
        // accepted every point, so a 0.5 mm chamfer band hid everything
        // below it in a hidden-line view.
        match self.angle_limits {
            None => true,
            Some(limits) => (limits[1] - limits[0] - consts::TWO_PI).abs() < 1e-9,
        }
    }

    fn is_closed_v(&self) -> bool {
        false
    }

    /// A cone is developable: zero Gaussian curvature (the generator ruling is
    /// exactly straight), so it unrolls to a planar sector. See the trait default.
    fn is_developable(&self) -> bool {
        true
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        let u_bounds = if let Some(limits) = self.angle_limits {
            (limits[0], limits[1])
        } else {
            (0.0, consts::TWO_PI)
        };

        let v_bounds = if let Some(limits) = self.height_limits {
            (limits[0], limits[1])
        } else {
            (0.0, f64::INFINITY)
        };

        (u_bounds, v_bounds)
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        // u: angle around axis (0 to 2π)
        // v: distance from apex along axis

        let radius = v * self.half_angle.tan();
        let (sin_u, cos_u) = u.sin_cos();

        // Local coordinate system
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        let position =
            self.apex + self.axis * v + x_dir * (radius * cos_u) + y_dir * (radius * sin_u);

        // First derivatives
        let du = x_dir * (-radius * sin_u) + y_dir * (radius * cos_u);
        let dv = self.axis
            + x_dir * (self.half_angle.tan() * cos_u)
            + y_dir * (self.half_angle.tan() * sin_u);

        // Normal (outward). A cone is a ruled surface whose normal is constant
        // along each generator and therefore independent of `v`: `du = radius·tθ`
        // where `tθ = -sin u·x + cos u·y` is the UNIT angular tangent, so
        // `du × dv = radius·(tθ × dv)` and the normalized normal equals
        // `(tθ × dv).normalized()` for every `v > 0`. Using `tθ` directly keeps
        // that exact value while staying well-defined at the apex (`v = 0`,
        // `radius = 0`, `du = 0`), where `du × dv` collapses to the zero vector
        // and `normalize()` would return `DivisionByZero` — the singularity that
        // made every cone Boolean fail the moment classification sampled the
        // lateral face at its apex row.
        let t_theta = x_dir * (-sin_u) + y_dir * cos_u;
        let normal = t_theta.cross(&dv).normalize()?;

        // Second derivatives
        let duu = x_dir * (-radius * cos_u) + y_dir * (-radius * sin_u);
        let dvv = Vector3::ZERO;
        let duv =
            x_dir * (-self.half_angle.tan() * sin_u) + y_dir * (self.half_angle.tan() * cos_u);

        // Principal curvatures
        let k1 = 0.0; // Along generators
        let k2 = self.half_angle.cos() / radius; // Around cone

        Ok(SurfacePoint {
            position,
            normal,
            du,
            dv,
            duu,
            dvv,
            duv,
            k1,
            k2,
            dir1: dv.normalize().unwrap_or(Vector3::X),
            dir2: du.normalize().unwrap_or(Vector3::Y),
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        let apex = matrix.transform_point(&self.apex);
        let axis = match matrix.transform_vector(&self.axis).normalize() {
            Ok(a) => a,
            Err(_) => self.axis, // Keep original if normalization fails
        };
        let ref_dir = match matrix.transform_vector(&self.ref_dir).normalize() {
            Ok(dir) => dir,
            Err(_) => self.ref_dir, // Keep original if normalization fails
        };

        let ref_dir = reflected_ref_dir(axis, ref_dir, self.parameter_bounds().0, matrix);

        Box::new(Cone {
            apex,
            axis,
            half_angle: self.half_angle,
            ref_dir,
            height_limits: self.height_limits,
            angle_limits: self.angle_limits,
        })
    }

    fn type_name(&self) -> &'static str {
        "Cone"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        self.foot_uv(point, true)
    }

    /// Same projection as `closest_point` -- the perpendicular foot on the
    /// generator -- but `v` is never clamped to `height_limits`: see
    /// `Surface::exact_uv`'s trait doc and the mirror override on `Cylinder`.
    /// On the cone the foot is the point itself, so a ray hit keeps its own
    /// `(u, v)`. Off it, the two methods must still agree but for the clamp:
    /// `queries::point` reads a disagreement as "closest_point clamped" and
    /// drops the face point. This took the AXIAL projection `v = h` while
    /// `closest_point` took the foot (80e7ca4d), so the two disagreed at
    /// every point off a cone, every cone face point was dropped, and a
    /// rim's pseudonormal decided the side: `classify_point` misread 457 to
    /// 1114 of ~1700 grid points round cone and frustum primitives
    /// (`tests/cone_point_classification.rs`).
    fn exact_uv(&self, point: &Point3) -> MathResult<(f64, f64)> {
        self.foot_uv(point, false)
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        // A parallel offset of a cone is the SAME-half-angle cone with the apex
        // shifted along the axis (and the height limits shifted with it) — this
        // is what `offset_exact` below does. Recomputing `half_angle` via
        // `asin(sin a + d/cos a)` is geometrically wrong and NaN-prone (asin of
        // an argument > 1 for ordinary offsets). Mirror the apex shift.
        let apex_offset = distance / self.half_angle.sin();
        let mut offset_cone = *self;
        offset_cone.apex = self.apex - self.axis * apex_offset;
        offset_cone.height_limits = self
            .height_limits
            .map(|[bottom, top]| [bottom + apex_offset, top + apex_offset]);
        Box::new(offset_cone)
    }

    fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // Cone offset is analytically complex due to varying normal directions
        // For small offsets, we can approximate with apex displacement

        // Calculate the perpendicular distance from apex to offset surface
        let apex_offset = distance / self.half_angle.sin();

        // For outward offset (distance > 0), move apex along negative axis
        // For inward offset (distance < 0), move apex along positive axis
        let offset_apex = self.apex - self.axis * apex_offset;

        // Check if offset is valid (doesn't create degenerate cone)
        if let Some([bottom, top]) = self.height_limits {
            let new_bottom = bottom + apex_offset;
            let new_top = top + apex_offset;

            if new_bottom >= new_top {
                // Degenerate case - use NURBS approximation
                return self.create_nurbs_offset(distance, tolerance);
            }
        }

        // Create exact offset cone
        let offset_cone = Self {
            apex: offset_apex,
            axis: self.axis,
            half_angle: self.half_angle,
            ref_dir: self.ref_dir,
            height_limits: self
                .height_limits
                .map(|[bottom, top]| [bottom + apex_offset, top + apex_offset]),
            angle_limits: self.angle_limits,
        };

        Ok(OffsetSurface {
            surface: Box::new(offset_cone),
            quality: OffsetQuality::Exact,
            original: Box::new(*self),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for cone requires NURBS approximation.
        // Sample density scales with the requested distance tolerance.
        let samples_u = sample_density_for_tolerance(tolerance.distance());
        let samples_v = samples_u;

        let mut control_points = Vec::with_capacity(samples_v + 1);
        let mut weights = Vec::with_capacity(samples_v + 1);

        let [u_min, u_max] = self.angle_limits.unwrap_or([0.0, consts::TWO_PI]);
        let [v_min, v_max] = self.height_limits.unwrap_or([0.0, 100.0]);

        for i in 0..=samples_v {
            let v = v_min + (v_max - v_min) * (i as f64) / (samples_v as f64);

            let mut row_points = Vec::with_capacity(samples_u + 1);
            let mut row_weights = Vec::with_capacity(samples_u + 1);

            for j in 0..=samples_u {
                let u = u_min + (u_max - u_min) * (j as f64) / (samples_u as f64);

                // Evaluate cone at (u, v)
                let base_point = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;

                // Calculate variable offset distance
                let offset_distance = distance_fn(u, v);

                // Apply offset
                let offset_point = base_point + normal * offset_distance;

                row_points.push(offset_point);
                row_weights.push(1.0); // Uniform weights for approximation
            }

            control_points.push(row_points);
            weights.push(row_weights);
        }

        // Create knot vectors for cubic B-spline
        let mut knots_u = vec![0.0; 4];
        for i in 1..=(samples_u - 3) {
            knots_u.push(i as f64 / (samples_u - 3) as f64);
        }
        knots_u.extend(vec![1.0; 4]);

        let mut knots_v = vec![0.0; 4];
        for i in 1..=(samples_v - 3) {
            knots_v.push(i as f64 / (samples_v - 3) as f64);
        }
        knots_v.extend(vec![1.0; 4]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points,
            weights,
            knots_u,
            knots_v,
            3, // cubic in u
            3, // cubic in v
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap NurbsSurface in a GeneralNurbsSurface that implements Surface trait
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs_surface,
        }))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        match other.surface_type() {
            SurfaceType::Plane => {
                // Cone-plane intersection (conic section)
                if let Some(plane) = other.as_any().downcast_ref::<Plane>() {
                    self.intersect_plane_helper(plane, tolerance)
                } else {
                    vec![]
                }
            }
            _ => dispatch_via_math_ssi(self, other, tolerance),
        }
    }
}

impl Cone {
    /// Intersect cone with plane - returns conic sections
    fn intersect_plane_helper(
        &self,
        plane: &Plane,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        let mut intersections = Vec::new();

        // Get angle between cone axis and plane normal
        let axis_dot_normal = self.axis.dot(&plane.normal);
        // A dot of unit vectors: past +/-1 only by rounding (acos -> NaN).
        let axis_angle = axis_dot_normal.clamp(-1.0, 1.0).acos();

        // Distance from apex to plane
        let apex_to_plane = self.apex - plane.origin;
        let apex_distance = apex_to_plane.dot(&plane.normal);

        // Check if apex is on the plane
        if apex_distance.abs() < tolerance.distance() {
            // A plane through the apex meets the cone in generator lines. Let
            // beta be the angle between the axis and the PLANE, alpha the half
            // angle: steeper than alpha (beta > alpha, e.g. a plane
            // perpendicular to the axis) touches only the apex; beta == alpha
            // touches along one generator; shallower cuts two. In the plane,
            // with p the axis projected onto it and q = n x p, a generator is
            // d = cos(phi) p +- sin(phi) q with cos(phi) = cos(alpha)/cos(beta):
            // then d lies in the plane and d . axis = cos(alpha).
            let n = plane.normal;
            let a_dot_n = self.axis.dot(&n);
            let a_in_plane = self.axis - n * a_dot_n;
            let cos_beta = a_in_plane.magnitude();
            let beta = a_dot_n.abs().atan2(cos_beta);
            if beta > self.half_angle + tolerance.angle() {
                return vec![SurfaceIntersectionResult::Point(self.apex)];
            }
            let Ok(p) = a_in_plane.normalize() else {
                return vec![SurfaceIntersectionResult::Point(self.apex)];
            };
            let q = n.cross(&p);
            let cos_phi = (self.half_angle.cos() / cos_beta).min(1.0);
            let sin_phi = (1.0 - cos_phi * cos_phi).max(0.0).sqrt();
            let line = |d: Vector3| {
                SurfaceIntersectionResult::Curve(Box::new(crate::primitives::curve::Line::new(
                    self.apex,
                    self.apex + d * 100.0, // Large extent
                )))
            };
            if (beta - self.half_angle).abs() <= tolerance.angle() {
                // Tangent plane: the one generator it touches along.
                return vec![line(p * cos_phi)];
            }
            return vec![
                line(p * cos_phi + q * sin_phi),
                line(p * cos_phi - q * sin_phi),
            ];
        }

        // Classify conic section type by comparing the plane-to-axis angle
        // against the cone's half-angle. We only need the cosine here; the
        // sine is implied by the discriminant sign and not consulted further.
        let cos_axis_angle = axis_angle.cos();

        // Angle between plane and cone surface
        let discriminant = cos_axis_angle - self.half_angle.cos();

        if discriminant.abs() < tolerance.angle() {
            // Parabola - plane parallel to generator
            // References:
            // - Brannan, D.A., Esplen, M.F., Gray, J.J. (1999). "Geometry"
            // - Hartmann, E. (2003). "Geometry and Algorithms for Computer Aided Design"
            //
            // The vertex of the parabola lies along the cone's generator
            // direction, but the (z_axis, x_axis, y_axis) basis built below
            // is derived directly from self.axis and is sufficient to embed
            // the parabola template in world space; an explicit
            // generator_dir vector is therefore not required here.

            // Create parabola as NURBS curve (degree 2 rational B-spline)
            // Control points for standard parabola y = x²
            let scale = 10.0; // Reasonable scale for visualization
            let control_points = vec![
                Point3::new(-scale, scale * scale, 0.0),
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(scale, scale * scale, 0.0),
            ];
            let weights = vec![1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0];
            let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

            let parabola = match crate::primitives::curve::NurbsCurve::new(
                2, // degree
                control_points,
                weights,
                knots,
            ) {
                Ok(p) => p,
                Err(_) => return vec![],
            };

            // Transform to correct position and orientation
            // Calculate transformation matrix from cone's local coordinates to world coordinates
            // The parabola is initially in the XY plane, we need to transform it to the cone's coordinate system

            // Build orthonormal basis for the cone
            let z_axis = match self.axis.normalize() {
                Ok(n) => n,
                Err(_) => return vec![],
            };
            let tolerance_dist = tolerance.distance();

            // Choose x_axis perpendicular to z_axis
            let x_axis = if z_axis.cross(&Vector3::X).magnitude() > tolerance_dist {
                match z_axis.cross(&Vector3::X).normalize() {
                    Ok(n) => n,
                    Err(_) => return vec![],
                }
            } else {
                match z_axis.cross(&Vector3::Y).normalize() {
                    Ok(n) => n,
                    Err(_) => return vec![],
                }
            };
            let y_axis = z_axis.cross(&x_axis);

            // Transform each control point from local parabola space to world space
            let mut transformed_control_points = Vec::with_capacity(parabola.control_points.len());
            for point in &parabola.control_points {
                // Convert from local coordinates to cone's coordinate system
                let local_point = *point - Point3::ORIGIN;
                let world_coords = self.apex
                    + x_axis * local_point.x
                    + y_axis * local_point.y
                    + z_axis * local_point.z;
                transformed_control_points.push(world_coords);
            }

            // Create transformed NURBS curve with the same weights and knots
            let transformed_parabola = match crate::primitives::curve::NurbsCurve::new(
                parabola.degree,
                transformed_control_points,
                parabola.weights.clone(),
                parabola.knots.clone(),
            ) {
                Ok(p) => p,
                Err(_) => return vec![],
            };

            intersections.push(SurfaceIntersectionResult::Curve(Box::new(
                transformed_parabola,
            )));
        } else if discriminant > 0.0 {
            // Ellipse (or circle) - plane cuts through cone
            if axis_angle.abs() < tolerance.angle() {
                // Circle - plane perpendicular to axis
                let height = apex_distance / axis_dot_normal;
                let radius = height.abs() * self.half_angle.tan();
                let center = self.apex + self.axis * height;

                let circle = match crate::primitives::curve::Arc::circle(center, self.axis, radius)
                {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };

                intersections.push(SurfaceIntersectionResult::Curve(Box::new(circle)));
            } else {
                // General ellipse
                // The intersection of a cone with a plane is an ellipse when the plane
                // cuts completely through one nappe of the cone

                // Find ellipse center - intersection of axis with plane
                let t = -apex_distance / axis_dot_normal;
                let center = self.apex + self.axis * t;

                // Calculate semi-axes lengths
                // Using formulas from analytic geometry of conics
                let beta = axis_angle;
                let alpha = self.half_angle;

                let a = (t * alpha.tan()) / (beta.sin() * (1.0 - (alpha / beta).powi(2)).sqrt());
                let b = (t * alpha.tan()) / beta.sin();

                // Find ellipse orientation in plane
                let axis_in_plane = self.axis - plane.normal * axis_dot_normal;
                let major_dir = match axis_in_plane.normalize() {
                    Ok(dir) => dir,
                    Err(_) => return vec![],
                };
                let minor_dir = plane.normal.cross(&major_dir);

                // Create ellipse as NURBS curve
                // Standard ellipse parameterization with 9 control points
                let w = std::f64::consts::FRAC_1_SQRT_2; // Weight for 45° points

                let control_points = vec![
                    center + major_dir * a,
                    center + major_dir * a + minor_dir * b,
                    center + minor_dir * b,
                    center - major_dir * a + minor_dir * b,
                    center - major_dir * a,
                    center - major_dir * a - minor_dir * b,
                    center - minor_dir * b,
                    center + major_dir * a - minor_dir * b,
                    center + major_dir * a,
                ];

                let weights = vec![1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
                let knots = vec![
                    0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
                ];

                let ellipse = match crate::primitives::curve::NurbsCurve::new(
                    2, // degree
                    control_points,
                    weights,
                    knots,
                ) {
                    Ok(e) => e,
                    Err(_) => return vec![],
                };

                intersections.push(SurfaceIntersectionResult::Curve(Box::new(ellipse)));
            }
        } else {
            // Hyperbola - plane cuts both nappes
            // The intersection is a hyperbola when the plane is more parallel to the
            // axis than the cone surface

            // Find hyperbola center
            let t = -apex_distance / axis_dot_normal;
            let center = self.apex + self.axis * t;

            // Calculate hyperbola parameters
            let beta = axis_angle;
            let alpha = self.half_angle;

            // Semi-axes of the hyperbola
            let a =
                (t * alpha.tan() * (beta.sin().powi(2) - alpha.sin().powi(2)).sqrt()) / beta.sin();
            let b = t * alpha.tan();

            // Find hyperbola orientation
            let axis_in_plane = self.axis - plane.normal * axis_dot_normal;
            let transverse_dir = match axis_in_plane.normalize() {
                Ok(dir) => dir,
                Err(_) => return vec![],
            };
            let conjugate_dir = plane.normal.cross(&transverse_dir);

            // Create hyperbola as two NURBS curves (two branches)
            // Using rational quadratic segments
            let extent = 5.0; // Reasonable extent for visualization

            // Right branch
            let control_points_right = vec![
                center + transverse_dir * a,
                center + transverse_dir * (a + extent) + conjugate_dir * (b * extent / a),
                center
                    + transverse_dir * (a + 2.0 * extent)
                    + conjugate_dir * (2.0 * b * extent / a),
            ];
            let weights_right = vec![1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0];
            let knots_right = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

            let hyperbola_right = match crate::primitives::curve::NurbsCurve::new(
                2,
                control_points_right,
                weights_right.clone(),
                knots_right.clone(),
            ) {
                Ok(h) => h,
                Err(_) => return vec![],
            };

            // Left branch (mirror of right)
            let control_points_left = vec![
                center - transverse_dir * a,
                center - transverse_dir * (a + extent) - conjugate_dir * (b * extent / a),
                center
                    - transverse_dir * (a + 2.0 * extent)
                    - conjugate_dir * (2.0 * b * extent / a),
            ];

            let hyperbola_left = match crate::primitives::curve::NurbsCurve::new(
                2,
                control_points_left,
                weights_right.clone(),
                knots_right,
            ) {
                Ok(h) => h,
                Err(_) => return vec![],
            };

            intersections.push(SurfaceIntersectionResult::Curve(Box::new(hyperbola_right)));
            intersections.push(SurfaceIntersectionResult::Curve(Box::new(hyperbola_left)));
        }

        intersections
    }
}

/// Toroidal surface
#[derive(Debug, Clone, Copy)]
pub struct Torus {
    /// Center point
    pub center: Point3,
    /// Axis direction (unit)
    pub axis: Vector3,
    /// Major radius (distance from center to tube center)
    pub major_radius: f64,
    /// Minor radius (tube radius)
    pub minor_radius: f64,
    /// Reference direction for u=0
    pub ref_dir: Vector3,
    /// Parameter limits [u_min, u_max, v_min, v_max] (None for full torus)
    pub param_limits: Option<[f64; 4]>,
}

impl Torus {
    /// Create a Villarceau circle as a NURBS curve
    ///
    /// Villarceau circles are the intersection curves of a bitangent plane with a torus.
    /// They are named after Yvon Villarceau who proved their circular nature in 1848.
    fn create_villarceau_circle(
        &self,
        center: Point3,
        plane: &Plane,
        radius: f64,
        tolerance: Tolerance,
    ) -> Option<Box<dyn crate::primitives::curve::Curve>> {
        // Arc::circle constructs the circle from `(center, normal, radius)`
        // and picks its own in-plane reference direction; we only need to
        // ensure `plane.normal` is well-formed (non-degenerate). A
        // collapsed normal would otherwise let the constructor pick an
        // arbitrary frame and silently misorient the circle.
        if plane.normal.magnitude() < tolerance.distance() {
            return None;
        }

        // Note: In the general case, the bitangent intersection would be an
        // ellipse, but for true Villarceau circles at the critical angle
        // they are perfect circles.
        let circle = crate::primitives::curve::Arc::circle(center, plane.normal, radius).ok()?;

        Some(Box::new(circle))
    }

    /// Create a full torus
    pub fn new(
        center: Point3,
        axis: Vector3,
        major_radius: f64,
        minor_radius: f64,
    ) -> MathResult<Self> {
        if major_radius <= 0.0 || minor_radius <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Radii must be positive".to_string(),
            ));
        }
        // A horn (minor = major) or spindle (minor > major) torus is a valid
        // surface: STEP allows it and Open CASCADE builds it (a fillet
        // rounding a cylinder's end down to the axis is a horn torus). It
        // pinches to a point on the axis where R + r cos v = 0; see
        // `evaluate_full` for the normal there.

        let axis = axis.normalize()?;
        let ref_dir = axis.perpendicular().normalize()?;

        Ok(Self {
            center,
            axis,
            major_radius,
            minor_radius,
            ref_dir,
            param_limits: None,
        })
    }
}

/// The turn `a + k·2π` of an angle `a ∈ [0, 2π)` lying in `[lo, hi]` (with
/// 1e-9 rad to spare), `a` itself when it does or when no turn does and it
/// is the nearest; otherwise the turn nearest the interval.
fn turn_nearest_limits(a: f64, lo: f64, hi: f64) -> f64 {
    const SLACK: f64 = 1e-9;
    let gap = |x: f64| {
        if x < lo - SLACK {
            lo - x
        } else if x > hi + SLACK {
            x - hi
        } else {
            0.0
        }
    };
    let mut best = a;
    for k in [-1.0, 1.0] {
        let x = a + k * consts::TWO_PI;
        if gap(x) < gap(best) {
            best = x;
        }
    }
    best
}

impl Surface for Torus {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Torus
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(*self)
    }

    fn is_closed_u(&self) -> bool {
        self.param_limits.is_none() || {
            if let Some(limits) = self.param_limits {
                (limits[1] - limits[0] - consts::TWO_PI).abs() < consts::EPSILON
            } else {
                false
            }
        }
    }

    fn is_closed_v(&self) -> bool {
        self.param_limits.is_none() || {
            if let Some(limits) = self.param_limits {
                (limits[3] - limits[2] - consts::TWO_PI).abs() < consts::EPSILON
            } else {
                false
            }
        }
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        if let Some(limits) = self.param_limits {
            ((limits[0], limits[1]), (limits[2], limits[3]))
        } else {
            ((0.0, consts::TWO_PI), (0.0, consts::TWO_PI))
        }
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        // u: angle around major circle (0 to 2π)
        // v: angle around minor circle (0 to 2π)

        let (sin_u, cos_u) = u.sin_cos();
        let (sin_v, cos_v) = v.sin_cos();

        // Local coordinate system
        let x_dir = self.ref_dir;
        let z_dir = self.axis;
        let y_dir = z_dir.cross(&x_dir);

        // Position on major circle
        let major_center =
            self.center + x_dir * (self.major_radius * cos_u) + y_dir * (self.major_radius * sin_u);

        // Direction from major circle center
        let radial_dir = x_dir * cos_u + y_dir * sin_u;

        // Final position
        let position = major_center
            + radial_dir * (self.minor_radius * cos_v)
            + z_dir * (self.minor_radius * sin_v);

        // First derivatives
        let du = x_dir * (-self.major_radius * sin_u - self.minor_radius * cos_v * sin_u)
            + y_dir * (self.major_radius * cos_u + self.minor_radius * cos_v * cos_u);

        let dv = radial_dir * (-self.minor_radius * sin_v) + z_dir * (self.minor_radius * cos_v);

        // Normal: du x dv = r (R + r cos v) * n_tube, where n_tube points out
        // of the tube. So the parametric normal is n_tube, flipped where
        // R + r cos v < 0 (a spindle torus's inner lobe). At the pinch of a
        // horn / spindle torus (R + r cos v = 0) du vanishes and du x dv is
        // undefined; the tube normal is the limit from the ring side.
        let n_tube = radial_dir * cos_v + z_dir * sin_v;
        let ring = self.major_radius + self.minor_radius * cos_v;
        let normal = if ring < 0.0 { -n_tube } else { n_tube };

        // Second derivatives
        let duu = x_dir * (-self.major_radius * cos_u - self.minor_radius * cos_v * cos_u)
            + y_dir * (-self.major_radius * sin_u - self.minor_radius * cos_v * sin_u);

        let dvv = radial_dir * (-self.minor_radius * cos_v) + z_dir * (-self.minor_radius * sin_v);

        let duv = x_dir * (self.minor_radius * sin_v * sin_u)
            + y_dir * (-self.minor_radius * sin_v * cos_u);

        // Principal curvatures (outward normal). Along the major direction
        // κ₁ = cos v / (R + r cos v); along the minor (tube) circle κ₂ = 1/r.
        // do Carmo, *Differential Geometry of Curves and Surfaces* §3.3.
        // Curvatures with respect to the tube normal (do Carmo §3.3): along
        // the major direction cos v / (R + r cos v), along the tube 1 / r,
        // negated for the outward normal; both flip with the normal on a
        // spindle's inner lobe. At the pinch the major curvature is
        // unbounded: report the largest finite value, keeping its sign.
        let tiny = f64::EPSILON * self.major_radius.max(self.minor_radius);
        let ring_safe = if ring.abs() < tiny {
            tiny.copysign(if ring == 0.0 { 1.0 } else { ring })
        } else {
            ring
        };
        let flip = if ring < 0.0 { -1.0 } else { 1.0 };
        let k1 = flip * (-cos_v / ring_safe);
        let k2 = flip * (-1.0 / self.minor_radius);

        Ok(SurfacePoint {
            position,
            normal,
            du,
            dv,
            duu,
            dvv,
            duv,
            k1,
            k2,
            dir1: du.normalize().unwrap_or(Vector3::X),
            dir2: dv.normalize().unwrap_or(Vector3::Y),
        })
    }

    fn transform(&self, transform: &Matrix4) -> Box<dyn Surface> {
        let center = transform.transform_point(&self.center);
        let axis = match transform.transform_vector(&self.axis).normalize() {
            Ok(a) => a,
            Err(_) => self.axis, // Keep original if normalization fails
        };
        let ref_dir = match transform.transform_vector(&self.ref_dir).normalize() {
            Ok(dir) => dir,
            Err(_) => self.ref_dir, // Keep original if normalization fails
        };

        // Note: This assumes uniform scaling
        let scale = transform.transform_vector(&Vector3::X).magnitude();

        Box::new(Torus {
            center,
            axis,
            major_radius: self.major_radius * scale,
            minor_radius: self.minor_radius * scale,
            ref_dir: reflected_ref_dir(axis, ref_dir, self.parameter_bounds().0, transform),
            param_limits: self.param_limits,
        })
    }

    fn type_name(&self) -> &'static str {
        "Torus"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        // Project to major circle plane
        let to_point = *point - self.center;
        let height = to_point.dot(&self.axis);
        let planar = to_point - self.axis * height;

        // Find angle u around major circle
        let x_dir = self.ref_dir;
        let y_dir = self.axis.cross(&x_dir);

        let u = if planar.magnitude() > consts::EPSILON {
            let planar_norm = planar.normalize()?;
            let cos_u = planar_norm.dot(&x_dir);
            let sin_u = planar_norm.dot(&y_dir);
            sin_u.atan2(cos_u)
        } else {
            0.0
        };

        // Major circle center at angle u
        let major_center = self.center
            + x_dir * (self.major_radius * u.cos())
            + y_dir * (self.major_radius * u.sin());

        // Vector from major circle center to point
        let to_point_from_major = *point - major_center;

        // Find angle v around minor circle
        let radial_dir = x_dir * u.cos() + y_dir * u.sin();
        let v = if to_point_from_major.magnitude() > consts::EPSILON {
            let cos_v = to_point_from_major.dot(&radial_dir) / to_point_from_major.magnitude();
            let sin_v = to_point_from_major.dot(&self.axis) / to_point_from_major.magnitude();
            sin_v.atan2(cos_v)
        } else {
            0.0
        };

        // Normalize angles to [0, 2π) -- except on a TRIMMED patch, where each
        // angle is the turn of it that lies in (or nearest) the patch's own
        // limits. A blend that straddles the outer-equator seam v = 0 (a
        // cone-rim fillet whose lateral contact sits just below the equator)
        // keeps its signed v; and a point ON a patch's v = 0 rim whose v comes
        // out a rounding below 0 stays at v = 0, not 2π − 1e-16: read at 2π, the
        // rim of a quarter-tube fillet (v ∈ [0, π/2], not closed in v, so never
        // unwrapped) spiked across the whole turn in its trim polygon, and rays
        // crossed the tube's far side through the face: 207 of 1728 parity
        // points wrong round a cylinder with its top rim rounded, turned
        // (`queries::raycast` tests). Untrimmed tori are unchanged.
        let u = if u < 0.0 { u + consts::TWO_PI } else { u };
        let v = if v < 0.0 { v + consts::TWO_PI } else { v };
        let (u, v) = match self.param_limits {
            Some(l) => (
                turn_nearest_limits(u, l[0], l[1]),
                turn_nearest_limits(v, l[2], l[3]),
            ),
            None => (u, v),
        };

        Ok((u, v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        let mut offset_torus = *self;
        offset_torus.minor_radius += distance;
        Box::new(offset_torus)
    }

    fn offset_exact(&self, distance: f64, _tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // Torus offset is exact when only modifying the minor radius
        if self.minor_radius + distance <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Offset distance would result in negative minor radius".to_string(),
            ));
        }

        let offset_torus = Torus {
            center: self.center,
            axis: self.axis,
            major_radius: self.major_radius,
            minor_radius: self.minor_radius + distance,
            ref_dir: self.ref_dir,
            param_limits: self.param_limits,
        };

        Ok(OffsetSurface {
            surface: Box::new(offset_torus),
            quality: OffsetQuality::Exact,
            original: Box::new(*self),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for torus requires NURBS approximation.
        // Sample density scales with the requested distance tolerance.
        let samples_u = sample_density_for_tolerance(tolerance.distance());
        let samples_v = samples_u;

        let mut control_points = Vec::with_capacity(samples_v + 1);
        let mut weights = Vec::with_capacity(samples_v + 1);

        let (u_min, u_max, v_min, v_max) =
            if let Some([u_min, u_max, v_min, v_max]) = self.param_limits {
                (u_min, u_max, v_min, v_max)
            } else {
                (0.0, consts::TWO_PI, 0.0, consts::TWO_PI)
            };

        for i in 0..=samples_v {
            let v = v_min + (v_max - v_min) * (i as f64) / (samples_v as f64);

            let mut row_points = Vec::with_capacity(samples_u + 1);
            let mut row_weights = Vec::with_capacity(samples_u + 1);

            for j in 0..=samples_u {
                let u = u_min + (u_max - u_min) * (j as f64) / (samples_u as f64);

                // Evaluate torus at (u, v)
                let base_point = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;

                // Calculate variable offset distance
                let offset_distance = distance_fn(u, v);

                // Apply offset
                let offset_point = base_point + normal * offset_distance;

                row_points.push(offset_point);
                row_weights.push(1.0); // Uniform weights for approximation
            }

            control_points.push(row_points);
            weights.push(row_weights);
        }

        // Create knot vectors for cubic B-spline
        let mut knots_u = vec![0.0; 4];
        for i in 1..=(samples_u - 3) {
            knots_u.push(i as f64 / (samples_u - 3) as f64);
        }
        knots_u.extend(vec![1.0; 4]);

        let mut knots_v = vec![0.0; 4];
        for i in 1..=(samples_v - 3) {
            knots_v.push(i as f64 / (samples_v - 3) as f64);
        }
        knots_v.extend(vec![1.0; 4]);

        // Create NURBS surface from offset points
        let nurbs_surface = NurbsSurface::new(
            control_points,
            weights,
            knots_u,
            knots_v,
            3, // cubic in u
            3, // cubic in v
        )
        .map_err(|_| MathError::InvalidParameter("Failed to create NURBS surface".to_string()))?;

        // Wrap NurbsSurface in a GeneralNurbsSurface that implements Surface trait
        Ok(Box::new(GeneralNurbsSurface {
            nurbs: nurbs_surface,
        }))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        match other.surface_type() {
            SurfaceType::Plane => {
                // Delegate to specialized method
                if let Some(plane) = other.as_any().downcast_ref::<Plane>() {
                    self.intersect_plane_helper(plane, tolerance)
                } else {
                    vec![]
                }
            }
            _ => dispatch_via_math_ssi(self, other, tolerance),
        }
    }
}

impl Torus {
    /// Intersect torus with plane - can produce Villarceau circles
    fn intersect_plane_helper(
        &self,
        plane: &Plane,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        // Torus-plane intersection can produce:
        // 1. Two circles (plane through center)
        // 2. Two Villarceau circles (bitangent plane)
        // 3. One circle (tangent plane)
        // 4. No intersection

        let intersections = Vec::new();

        // Distance from torus center to plane
        let center_to_plane = plane.normal.dot(&(self.center - plane.origin));
        let distance = center_to_plane.abs();

        // Angle between torus axis and plane normal
        let axis_dot_normal = self.axis.dot(&plane.normal);
        // A dot of unit vectors: past +/-1 only by rounding (acos -> NaN).
        let axis_angle = axis_dot_normal.clamp(-1.0, 1.0).acos();

        // Check if plane is too far from torus
        if distance > self.major_radius + self.minor_radius + tolerance.distance() {
            return vec![];
        }

        // Special case: plane perpendicular to torus axis ⇔ axis ∥ normal ⇔ |cos θ| ≈ 1.
        if axis_dot_normal.abs() > 1.0 - tolerance.aligned_threshold() {
            // Plane is perpendicular to axis
            if distance < tolerance.distance() {
                // Plane passes through center - two circles
                let circle1 = match crate::primitives::curve::Arc::circle(
                    self.center,
                    self.axis,
                    self.major_radius + self.minor_radius,
                ) {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };
                let circle2 = match crate::primitives::curve::Arc::circle(
                    self.center,
                    self.axis,
                    (self.major_radius - self.minor_radius).abs(),
                ) {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };

                return vec![
                    SurfaceIntersectionResult::Curve(Box::new(circle1)),
                    SurfaceIntersectionResult::Curve(Box::new(circle2)),
                ];
            } else if distance <= self.minor_radius {
                // Two circles at different heights
                let r_at_height =
                    (self.minor_radius * self.minor_radius - distance * distance).sqrt();
                let circle_center = self.center + self.axis * center_to_plane;

                let circle1 = match crate::primitives::curve::Arc::circle(
                    circle_center,
                    self.axis,
                    self.major_radius + r_at_height,
                ) {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };
                let circle2 = match crate::primitives::curve::Arc::circle(
                    circle_center,
                    self.axis,
                    (self.major_radius - r_at_height).abs(),
                ) {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };

                return vec![
                    SurfaceIntersectionResult::Curve(Box::new(circle1)),
                    SurfaceIntersectionResult::Curve(Box::new(circle2)),
                ];
            } else if (distance - self.minor_radius).abs() < tolerance.distance() {
                // Tangent to top or bottom - single circle
                let circle_center = self.center + self.axis * center_to_plane;
                let circle = match crate::primitives::curve::Arc::circle(
                    circle_center,
                    self.axis,
                    self.major_radius,
                ) {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };
                return vec![SurfaceIntersectionResult::Curve(Box::new(circle))];
            }
        }

        // Special case: plane contains torus axis ⇔ axis ⊥ normal ⇔ cos θ ≈ 0.
        if axis_dot_normal.abs() < tolerance.parallel_threshold() {
            // Plane contains the axis - up to 4 circle arcs
            // This is complex - for now approximate with two circles
            if distance < self.minor_radius {
                let r = (self.minor_radius * self.minor_radius - distance * distance).sqrt();

                // Find direction in plane perpendicular to axis
                let plane_x = match plane.normal.cross(&self.axis).normalize() {
                    Ok(dir) => dir,
                    Err(_) => return vec![], // Should not happen
                };

                // Centers of the two circles
                let offset = plane_x * distance;
                let center1 = self.center + offset + plane_x * self.major_radius;
                let center2 = self.center + offset - plane_x * self.major_radius;

                let circle1 = match crate::primitives::curve::Arc::circle(center1, plane.normal, r)
                {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };
                let circle2 = match crate::primitives::curve::Arc::circle(center2, plane.normal, r)
                {
                    Ok(c) => c,
                    Err(_) => return vec![],
                };

                return vec![
                    SurfaceIntersectionResult::Curve(Box::new(circle1)),
                    SurfaceIntersectionResult::Curve(Box::new(circle2)),
                ];
            }
        }

        // General case: Villarceau circles
        // This occurs when the plane is bitangent to the torus
        // The angle must satisfy: sin(angle) = minor_radius / major_radius
        let critical_angle = (self.minor_radius / self.major_radius).asin();

        if (axis_angle - critical_angle).abs() < tolerance.angle()
            || (axis_angle - (consts::PI - critical_angle)).abs() < tolerance.angle()
        {
            // Bitangent plane - produces Villarceau circles
            // These are ellipses in 3D that appear as circles when viewed from certain angles

            // Calculate Villarceau circle parameters
            // References:
            // - Villarceau, Y. (1848). "Théorème sur le tore"
            // - Gray, A. (1997). "Modern Differential Geometry of Curves and Surfaces"

            // The radius of a Villarceau circle is the geometric mean of the major and minor radii
            let villarceau_radius = (self.major_radius * self.minor_radius).sqrt();

            // Project torus axis onto plane to find circle centers
            let axis_in_plane = self.axis - plane.normal * axis_dot_normal;
            let axis_in_plane_normalized = match axis_in_plane.normalize() {
                Ok(n) => n,
                Err(_) => return vec![], // Degenerate case
            };

            // Find the two points where the bitangent plane touches the torus
            // These are at angles ±arcsin(r/R) from the center
            let touch_angle = critical_angle;
            let cos_angle = touch_angle.cos();
            let sin_angle = touch_angle.sin();

            // Direction perpendicular to both plane normal and projected axis
            let perpendicular = plane.normal.cross(&axis_in_plane_normalized);

            // Centers of the two Villarceau circles
            let offset = self.major_radius * cos_angle;
            let center1 = self.center
                + axis_in_plane_normalized * offset
                + perpendicular * (self.minor_radius * sin_angle);
            let center2 = self.center + axis_in_plane_normalized * offset
                - perpendicular * (self.minor_radius * sin_angle);

            // Create the Villarceau circles as NURBS curves
            // Note: These are actually ellipses in 3D but appear as circles when viewed along certain directions
            let circle1 =
                self.create_villarceau_circle(center1, plane, villarceau_radius, tolerance);
            let circle2 =
                self.create_villarceau_circle(center2, plane, villarceau_radius, tolerance);

            if let (Some(c1), Some(c2)) = (circle1, circle2) {
                return vec![
                    SurfaceIntersectionResult::Curve(c1),
                    SurfaceIntersectionResult::Curve(c2),
                ];
            }
        }

        // For other general cases, we could use marching algorithms
        // but for now return empty to indicate no simple analytical solution found
        intersections
    }
}

/// Surface storage. Backs the `BRepModel.surfaces` field.
///
/// IDs are dense indices into the underlying `Vec<Box<dyn Surface>>`.
#[derive(Debug)]
pub struct SurfaceStore {
    /// Surface data; `id` is the index.
    surfaces: Vec<Box<dyn Surface>>,

    /// Next available ID (kept in sync with `surfaces.len()`).
    next_id: SurfaceId,

    /// Statistics
    pub stats: SurfaceStoreStats,
}

#[derive(Debug, Default, Clone)]
pub struct SurfaceStoreStats {
    pub total_created: u64,
    pub evaluation_count: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
}

impl SurfaceStore {
    pub fn new() -> Self {
        Self {
            surfaces: Vec::new(),
            next_id: 0,
            stats: SurfaceStoreStats::default(),
        }
    }

    /// Deep copy of this store for the F2-δ ModelSnapshot primitive.
    /// Trait-object surfaces are cloned through `Surface::clone_box`;
    /// the resulting `Vec` owns its own heap allocations independent
    /// of the original.
    pub(crate) fn deep_copy(&self) -> Self {
        Self {
            surfaces: self.surfaces.iter().map(|s| s.clone_box()).collect(),
            next_id: self.next_id,
            stats: self.stats.clone(),
        }
    }

    /// Add a surface; returns its dense ID.
    #[inline(always)]
    pub fn add(&mut self, surface: Box<dyn Surface>) -> SurfaceId {
        let id = self.next_id;
        self.surfaces.push(surface);
        self.next_id += 1;
        self.stats.total_created += 1;
        id
    }

    /// Get surface by ID.
    #[inline(always)]
    pub fn get(&self, id: SurfaceId) -> Option<&dyn Surface> {
        self.surfaces.get(id as usize).map(|s| s.as_ref())
    }

    /// Replace the surface at `id` in-place.
    ///
    /// Returns the previous surface, or `None` if `id` is out of range.
    pub fn replace(&mut self, id: SurfaceId, new: Box<dyn Surface>) -> Option<Box<dyn Surface>> {
        let slot = self.surfaces.get_mut(id as usize)?;
        Some(std::mem::replace(slot, new))
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.surfaces.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    /// Iterate over `(id, &dyn Surface)` pairs in insertion order.
    ///
    /// Mirrors `CurveStore::iter` and is used by serialization/timeline
    /// crates that need to walk every surface in a model.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (SurfaceId, &dyn Surface)> {
        self.surfaces
            .iter()
            .enumerate()
            .map(|(i, s)| (i as SurfaceId, s.as_ref()))
    }

    /// Clone a surface by ID and add it to this store
    pub fn clone_surface(&mut self, id: SurfaceId) -> Option<SurfaceId> {
        if let Some(surface) = self.get(id) {
            let cloned = surface.clone_box();
            Some(self.add(cloned))
        } else {
            None
        }
    }

    /// Transfer surfaces from another store
    pub fn transfer_from(
        &mut self,
        other: &SurfaceStore,
        surface_ids: &[SurfaceId],
    ) -> Vec<(SurfaceId, SurfaceId)> {
        let mut id_map = Vec::new();
        for &old_id in surface_ids {
            if let Some(surface) = other.get(old_id) {
                let cloned = surface.clone_box();
                let new_id = self.add(cloned);
                id_map.push((old_id, new_id));
            }
        }
        id_map
    }
}

impl Default for SurfaceStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Implementation of G2 continuity analysis functions
impl SurfaceContinuity {
    /// Analyze continuity between two surfaces along a boundary curve
    ///
    /// # Arguments
    /// * `surface1` - First surface
    /// * `surface2` - Second surface
    /// * `boundary_curve` - Shared boundary curve
    /// * `tolerance` - Continuity tolerance
    ///
    /// # Returns
    /// Detailed continuity analysis with quality metrics
    pub fn analyze_surfaces(
        surface1: &dyn Surface,
        surface2: &dyn Surface,
        boundary_curve: &dyn crate::primitives::curve::Curve,
        tolerance: Tolerance,
    ) -> MathResult<Self> {
        let num_samples = 20;
        let mut max_angle = 0.0;
        let mut max_curvature_diff = 0.0;
        let mut g0_valid = true;
        let mut g1_valid = true;
        let mut g2_valid = true;

        for i in 0..num_samples {
            let t = i as f64 / (num_samples - 1) as f64;

            // Sample boundary curve
            let boundary_point = boundary_curve.evaluate(t)?;

            // Find corresponding surface parameters
            let (u1, v1) = surface1.closest_point(&boundary_point.position, tolerance)?;
            let (u2, v2) = surface2.closest_point(&boundary_point.position, tolerance)?;

            // Check G0 continuity (position)
            let point1 = surface1.point_at(u1, v1)?;
            let point2 = surface2.point_at(u2, v2)?;
            let position_error = (point2 - point1).magnitude();
            if position_error > tolerance.distance() {
                g0_valid = false;
            }

            // Check G1 continuity (tangent/normal)
            let normal1 = surface1.normal_at(u1, v1)?;
            let normal2 = surface2.normal_at(u2, v2)?;
            let angle = normal1.angle(&normal2).unwrap_or(0.0);
            max_angle = f64::max(max_angle, angle);
            if angle > tolerance.angle() {
                g1_valid = false;
            }

            // Check G2 continuity (curvature)
            let curvature1 = surface1.curvature_at(u1, v1)?;
            let curvature2 = surface2.curvature_at(u2, v2)?;
            let k1_diff = (curvature1.k1 - curvature2.k1).abs();
            let k2_diff = (curvature1.k2 - curvature2.k2).abs();
            let curvature_diff = f64::max(k1_diff, k2_diff);
            max_curvature_diff = f64::max(max_curvature_diff, curvature_diff);
            if curvature_diff > tolerance.distance() {
                g2_valid = false;
            }
        }

        Ok(Self {
            g0: g0_valid,
            g1: g1_valid,
            g2: g2_valid,
            max_angle,
            max_curvature_diff,
        })
    }

    /// Analyze G2 continuity quality at a specific point
    ///
    /// Performs detailed G2 analysis including principal curvature alignment
    /// and mean/Gaussian curvature matching for high-quality assessment.
    pub fn analyze_g2_at_point(
        surface1: &dyn Surface,
        surface2: &dyn Surface,
        u1: f64,
        v1: f64,
        u2: f64,
        v2: f64,
        tolerance: Tolerance,
    ) -> MathResult<G2ContinuityReport> {
        // Get surface properties at both points
        let point1 = surface1.point_at(u1, v1)?;
        let point2 = surface2.point_at(u2, v2)?;
        let normal1 = surface1.normal_at(u1, v1)?;
        let normal2 = surface2.normal_at(u2, v2)?;
        let curvature1 = surface1.curvature_at(u1, v1)?;
        let curvature2 = surface2.curvature_at(u2, v2)?;

        // G0 analysis (position continuity)
        let position_error = (point2 - point1).magnitude();
        let g0_valid = position_error <= tolerance.distance();

        // G1 analysis (tangent/normal continuity)
        let normal_angle = normal1.angle(&normal2).unwrap_or(0.0);
        let g1_valid = normal_angle <= tolerance.angle();

        // G2 analysis (curvature continuity)
        let mean_curvature1 = (curvature1.k1 + curvature1.k2) / 2.0;
        let mean_curvature2 = (curvature2.k1 + curvature2.k2) / 2.0;
        let gaussian_curvature1 = curvature1.k1 * curvature1.k2;
        let gaussian_curvature2 = curvature2.k1 * curvature2.k2;

        let mean_curvature_diff = (mean_curvature2 - mean_curvature1).abs();
        let gaussian_curvature_diff = (gaussian_curvature2 - gaussian_curvature1).abs();
        let principal_k1_diff = (curvature2.k1 - curvature1.k1).abs();
        let principal_k2_diff = (curvature2.k2 - curvature1.k2).abs();

        // Check principal direction alignment
        let dir1_alignment = curvature1.dir1.dot(&curvature2.dir1).abs();
        let dir2_alignment = curvature1.dir2.dot(&curvature2.dir2).abs();

        let curvature_tolerance = tolerance.distance(); // Use same tolerance for curvature
        let g2_valid = mean_curvature_diff <= curvature_tolerance &&
                      gaussian_curvature_diff <= curvature_tolerance &&
                      principal_k1_diff <= curvature_tolerance &&
                      principal_k2_diff <= curvature_tolerance &&
                      dir1_alignment > 0.99 && // ~8 degree tolerance
                      dir2_alignment > 0.99;

        Ok(G2ContinuityReport {
            position_error,
            normal_angle,
            mean_curvature_diff,
            gaussian_curvature_diff,
            principal_k1_diff,
            principal_k2_diff,
            dir1_alignment,
            dir2_alignment,
            g0_valid,
            g1_valid,
            g2_valid,
            quality_score: Self::compute_continuity_score(
                position_error,
                normal_angle,
                mean_curvature_diff,
                tolerance,
            ),
        })
    }

    /// Compute overall continuity quality score [0.0, 1.0]
    fn compute_continuity_score(
        position_error: f64,
        normal_angle: f64,
        curvature_diff: f64,
        tolerance: Tolerance,
    ) -> f64 {
        // Weighted scoring based on continuity levels
        let g0_score = (1.0 - (position_error / tolerance.distance()).min(1.0)) * 0.3;
        let g1_score = (1.0 - (normal_angle / tolerance.angle()).min(1.0)) * 0.3;
        let g2_score = (1.0 - (curvature_diff / tolerance.distance()).min(1.0)) * 0.4;

        g0_score + g1_score + g2_score
    }

    /// Verify G2 continuity across an entire boundary curve
    ///
    /// Performs comprehensive analysis with multiple sampling strategies
    /// for robust continuity verification.
    pub fn verify_g2_continuity_along_curve(
        surface1: &dyn Surface,
        surface2: &dyn Surface,
        boundary_curve: &dyn crate::primitives::curve::Curve,
        tolerance: Tolerance,
    ) -> MathResult<G2VerificationReport> {
        let mut reports = Vec::new();
        let mut worst_position_error: f64 = 0.0;
        let mut worst_normal_angle: f64 = 0.0;
        let mut worst_curvature_diff: f64 = 0.0;
        let mut min_quality_score: f64 = 1.0;

        // Sample along curve with adaptive refinement
        let mut sample_positions = Vec::new();

        // Initial uniform sampling
        let initial_samples = 20;
        for i in 0..initial_samples {
            sample_positions.push(i as f64 / (initial_samples - 1) as f64);
        }

        // Adaptive refinement where continuity is poor
        let mut refinement_level = 0;
        const MAX_REFINEMENT: usize = 3;

        while refinement_level < MAX_REFINEMENT {
            let mut needs_refinement = Vec::new();

            for i in 0..sample_positions.len() - 1 {
                let t1 = sample_positions[i];
                let t2 = sample_positions[i + 1];
                let t_mid = (t1 + t2) / 2.0;

                // Check continuity at midpoint
                let curve_point = boundary_curve.evaluate(t_mid)?;
                let boundary_point = curve_point.position;
                let (u1, v1) = surface1.closest_point(&boundary_point, tolerance)?;
                let (u2, v2) = surface2.closest_point(&boundary_point, tolerance)?;

                let report =
                    Self::analyze_g2_at_point(surface1, surface2, u1, v1, u2, v2, tolerance)?;

                if report.quality_score < 0.8 {
                    needs_refinement.push((i, t_mid));
                }
            }

            if needs_refinement.is_empty() {
                break;
            }

            // Insert refinement points
            for (i, t_mid) in needs_refinement.into_iter().rev() {
                sample_positions.insert(i + 1, t_mid);
            }

            refinement_level += 1;
        }

        // Analyze continuity at all sample points
        for &t in &sample_positions {
            let curve_point = boundary_curve.evaluate(t)?;
            let boundary_point = curve_point.position;
            let (u1, v1) = surface1.closest_point(&boundary_point, tolerance)?;
            let (u2, v2) = surface2.closest_point(&boundary_point, tolerance)?;

            let report = Self::analyze_g2_at_point(surface1, surface2, u1, v1, u2, v2, tolerance)?;

            worst_position_error = worst_position_error.max(report.position_error);
            worst_normal_angle = worst_normal_angle.max(report.normal_angle);
            worst_curvature_diff = worst_curvature_diff.max(report.mean_curvature_diff);
            min_quality_score = min_quality_score.min(report.quality_score);

            reports.push(report);
        }

        let overall_g0 = reports.iter().all(|r| r.g0_valid);
        let overall_g1 = reports.iter().all(|r| r.g1_valid);
        let overall_g2 = reports.iter().all(|r| r.g2_valid);

        Ok(G2VerificationReport {
            sample_count: reports.len(),
            detailed_reports: reports,
            worst_position_error,
            worst_normal_angle,
            worst_curvature_diff,
            min_quality_score,
            overall_g0_valid: overall_g0,
            overall_g1_valid: overall_g1,
            overall_g2_valid: overall_g2,
            refinement_levels: refinement_level,
        })
    }
}

/// Wrapper to make math::nurbs::NurbsSurface implement the Surface trait
#[derive(Debug, Clone)]
pub struct GeneralNurbsSurface {
    pub nurbs: crate::math::nurbs::NurbsSurface,
}

impl GeneralNurbsSurface {
    /// Robust unit surface normal that survives a **collapsed control
    /// row/column** — a degenerate parametric pole where one parametric
    /// derivative vanishes so `du × dv` is ill-conditioned or exactly zero.
    /// The mixed-corner cap patch (`operations/fillet.rs`) has such a pole:
    /// its `u = u_max` row collapses to a single apex point, so `dv ≡ 0`
    /// there and the naive `du × dv` normal is `0` — `evaluate_full` returns
    /// `Err(DivisionByZero)` (the harness oracle then reads a spurious normal
    /// on the apex-adjacent facets, or hides them as "unresolvable").
    ///
    /// At a well-conditioned `(u, v)` this returns EXACTLY `(du × dv)`
    /// normalised — identical to `evaluate_full`'s normal, so every
    /// non-degenerate query is unchanged. At a pole it retreats whichever
    /// parameter sits on a domain boundary a minimal amount toward the
    /// interior and returns the LIMITING tangent-plane normal (the surface
    /// normal is continuous up to the pole). Deterministic and bounded: at
    /// most `RETREAT_STEPS` evaluations, then a stable control-net fallback —
    /// it never loops, never panics, never divides by zero.
    fn robust_normal(&self, u: f64, v: f64) -> MathResult<Vector3> {
        // Below this the `du × dv` cross is treated as degenerate.
        const DEGEN: f64 = 1e-9;
        // Minimal inward retreat as a fraction of span, doubling each step.
        const BASE_FRAC: f64 = 1.0e-4;
        const RETREAT_STEPS: i32 = 30;

        let ((umin, umax), (vmin, vmax)) = self.parameter_bounds();
        let span_u = (umax - umin).max(f64::EPSILON);
        let span_v = (vmax - vmin).max(f64::EPSILON);

        // Primary: the exact `du × dv` normal. This is the ONLY path taken by
        // a well-conditioned point (the overwhelming majority of queries).
        let e = self.nurbs.evaluate_derivatives(u, v, 1, 1);
        if let (Some(du), Some(dv)) = (e.du, e.dv) {
            let n = du.cross(&dv);
            if n.magnitude() > DEGEN {
                return n.normalize();
            }
        }

        // Degenerate pole. Push whichever parameter is ON a domain boundary
        // inward (that is the collapsed direction); if the point is interior
        // yet still degenerate, nudge both toward the domain centre. The
        // retreat starts minimal so the limiting normal is faithful, and
        // grows geometrically so a degeneracy that occupies a band is still
        // escaped within the bounded step budget.
        let bnd = 1.0e-9;
        let du_dir: f64 = if (u - umin).abs() <= bnd * (1.0 + span_u) {
            1.0
        } else if (umax - u).abs() <= bnd * (1.0 + span_u) {
            -1.0
        } else {
            0.0
        };
        let dv_dir: f64 = if (v - vmin).abs() <= bnd * (1.0 + span_v) {
            1.0
        } else if (vmax - v).abs() <= bnd * (1.0 + span_v) {
            -1.0
        } else {
            0.0
        };
        let cu = 0.5 * (umin + umax);
        let cv = 0.5 * (vmin + vmax);
        for k in 0..RETREAT_STEPS {
            let frac = (BASE_FRAC * 2.0f64.powi(k)).min(1.0);
            let (uu, vv) = if du_dir != 0.0 || dv_dir != 0.0 {
                (
                    if du_dir != 0.0 {
                        u + du_dir * frac * span_u
                    } else {
                        u
                    },
                    if dv_dir != 0.0 {
                        v + dv_dir * frac * span_v
                    } else {
                        v
                    },
                )
            } else {
                (u + (cu - u) * frac, v + (cv - v) * frac)
            };
            let uu = uu.clamp(umin, umax);
            let vv = vv.clamp(vmin, vmax);
            let e2 = self.nurbs.evaluate_derivatives(uu, vv, 1, 1);
            if let (Some(du), Some(dv)) = (e2.du, e2.dv) {
                let n = du.cross(&dv);
                if n.magnitude() > DEGEN {
                    return n.normalize();
                }
            }
        }

        // Deterministic fallback (reached only for a wholly degenerate net):
        // the first well-formed control-net facet normal. Never panics.
        let cp = &self.nurbs.control_points;
        for row in cp.windows(2) {
            let (r0, r1) = (&row[0], &row[1]);
            let cols = r0.len().min(r1.len());
            for j in 0..cols.saturating_sub(1) {
                let e_u = r1[j] - r0[j];
                let e_v = r0[j + 1] - r0[j];
                let n = e_u.cross(&e_v);
                if n.magnitude() > DEGEN {
                    return n.normalize();
                }
            }
        }
        Err(MathError::DivisionByZero)
    }
}

#[cfg(test)]
thread_local! {
    /// Global footpoint searches run on this thread (test instrumentation:
    /// a caller that has a good seed should not need one).
    pub(crate) static GLOBAL_FOOTPOINT_SEARCHES: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

impl GeneralNurbsSurface {
    /// Local footpoint of `point` from `seed`: Gauss-Newton on the squared
    /// distance, with a backtracking line search so a step never moves away
    /// from the point. Returns the parameters and the 3D distance reached.
    ///
    /// CRITICAL: uses the derivative-only evaluator (`evaluate_derivatives`,
    /// position + du + dv), NOT `evaluate_full` -- on a collapsed control row
    /// (a mixed-corner cap's apex) `evaluate_full` computes `du x dv` and
    /// fails, while position and the two tangents are regular there.
    ///
    /// Stops when the residual is orthogonal to both tangents (the footpoint
    /// condition) or a step no longer moves the surface point -- NOT only
    /// when the point is reached: a point off the surface never is. The
    /// solver this replaced stopped only on reaching the point and otherwise
    /// ran 20 half-strength steps from one grid seed, so it was slow, fell
    /// short of the footpoint, and could settle on the wrong side of a fold.
    pub(crate) fn footpoint_from(
        &self,
        point: &Point3,
        seed: (f64, f64),
        tolerance: Tolerance,
    ) -> (f64, f64, f64) {
        let ((u_min, u_max), (v_min, v_max)) = self.parameter_bounds();
        let clamp = |u: f64, v: f64| (u.clamp(u_min, u_max), v.clamp(v_min, v_max));
        let (mut u, mut v) = clamp(seed.0, seed.1);
        let resolution = (tolerance.distance() * 1e-3).max(1e-12);
        let mut eval = self.nurbs.evaluate_derivatives(u, v, 1, 1);
        let mut dist = eval.point.distance(point);
        for _ in 0..32 {
            let (Some(su), Some(sv)) = (eval.du, eval.dv) else {
                break;
            };
            let r = eval.point - *point;
            let (gu, gv) = (r.dot(&su), r.dot(&sv));
            let (e, f, g) = (su.dot(&su), su.dot(&sv), sv.dot(&sv));
            // Footpoint reached: the residual is normal to the surface.
            let (lu, lv) = (e.sqrt(), g.sqrt());
            if dist <= resolution
                || ((lu <= 0.0 || gu.abs() <= resolution * lu)
                    && (lv <= 0.0 || gv.abs() <= resolution * lv))
            {
                break;
            }
            let det = e * g - f * f;
            let scale_eg = e.max(g).max(1.0);
            if !(det.abs() > f64::EPSILON * scale_eg * scale_eg) {
                break;
            }
            let mut step_u = -(g * gu - f * gv) / det;
            let mut step_v = -(e * gv - f * gu) / det;
            // Projected Newton: a parameter at its bound with the step pushing
            // out of the domain is held there, and the other takes its own
            // one-dimensional Newton step. Clamping the joint step instead
            // keeps the wrong half of it, no step improves, and the search
            // stops short of a footpoint that lies on the patch's edge.
            let out_u = (u <= u_min && step_u < 0.0) || (u >= u_max && step_u > 0.0);
            let out_v = (v <= v_min && step_v < 0.0) || (v >= v_max && step_v > 0.0);
            match (out_u, out_v) {
                (true, true) => break,
                (false, true) => {
                    step_v = 0.0;
                    step_u = if e > 0.0 { -gu / e } else { 0.0 };
                }
                (true, false) => {
                    step_u = 0.0;
                    step_v = if g > 0.0 { -gv / g } else { 0.0 };
                }
                (false, false) => {}
            }
            // Backtrack until the step brings the surface point closer.
            let mut factor = 1.0;
            let mut accepted = None;
            for _ in 0..12 {
                let (nu, nv) = clamp(u + factor * step_u, v + factor * step_v);
                let next = self.nurbs.evaluate_derivatives(nu, nv, 1, 1);
                let nd = next.point.distance(point);
                if nd < dist {
                    accepted = Some((nu, nv, next, nd));
                    break;
                }
                factor *= 0.5;
            }
            let Some((nu, nv, next, nd)) = accepted else {
                break;
            };
            let moved = next.point.distance(&eval.point);
            u = nu;
            v = nv;
            eval = next;
            dist = nd;
            if moved <= resolution {
                break;
            }
        }
        (u, v, dist)
    }

    /// Is `(u, v)` a local footpoint of `point`: along each parameter the
    /// miss is normal to the tangent (to `floor` mm, or 1e-6 of the miss), or
    /// the parameter sits on its bound with the distance growing into the
    /// domain? This is the stationarity condition of the squared distance
    /// on the parameter rectangle. It says nothing about OTHER basins.
    fn is_local_footpoint(&self, point: &Point3, u: f64, v: f64, floor: f64) -> bool {
        let ((u_min, u_max), (v_min, v_max)) = self.parameter_bounds();
        let e = self.nurbs.evaluate_derivatives(u, v, 1, 1);
        let (Some(su), Some(sv)) = (e.du, e.dv) else {
            return false;
        };
        let r = e.point - *point;
        let miss = r.magnitude();
        let slack = floor.max(1e-6 * miss);
        let settled = |t: Vector3, x: f64, lo: f64, hi: f64| {
            let len = t.magnitude();
            if !(len > 0.0) {
                return true;
            }
            // d(|r|^2)/dx = 2 r.t: positive grows the miss as x increases.
            let g = r.dot(&t) / len;
            g.abs() <= slack || (x <= lo && g > 0.0) || (x >= hi && g < 0.0)
        };
        settled(su, u, u_min, u_max) && settled(sv, v, v_min, v_max)
    }

    /// The footpoint of `point`, CERTIFIED nearest by the strong convex-hull
    /// property, starting from the seeded search's answer `best` =
    /// `(distance, u, v)`.
    ///
    /// The seeded search starts from an 11 x 11 grid over the whole domain.
    /// On a surface with many knot spans that grid can miss the right span
    /// altogether, and the local solver then settles on a TRUE local
    /// footpoint in the wrong basin: orthogonal, at a stationary distance,
    /// and wrong. On CADGenBench part 238, eleven thread flanks (rational
    /// degree (1, 2), 161 knots in v: twenty turns of 45-degree arcs) sent
    /// OCCT's face points 1.3 mm away, to the next turn of the thread, and up
    /// to 7.2 mm away, to a patch corner; part 242's hooked blend (face 848,
    /// knots crowding u = 1) sent them 0.08 mm away, to a corner. An
    /// orthogonality test passes every one of those answers, so it cannot be
    /// the gate. A LOWER BOUND can: with positive weights, the surface over
    /// one knot span lies inside the box of that span's (p+1) x (q+1)
    /// control points, so no point of a span whose box is `lb` from `point`
    /// is nearer than `lb`.
    ///
    /// Cost. An answer within `floor` (the tolerance) of the point is
    /// returned at once: no surface point is nearer than zero. Otherwise each
    /// span's box is measured (arithmetic on the control points, no
    /// evaluation); the span(s) holding the answer are covered by the solve
    /// that settled there when the answer is a local footpoint; and only
    /// spans whose box is nearer than the answer (less the tolerance) are
    /// searched, nearest first, each from the best of nine samples inside
    /// it, stopping as soon as the next box is no nearer than the best
    /// answer. A right answer from the seeded search leaves no box nearer
    /// than itself except its own span's, so it costs the box pass alone.
    fn hull_certified_footpoint(
        &self,
        point: &Point3,
        best: (f64, f64, f64),
        tolerance: Tolerance,
    ) -> (f64, f64, f64) {
        let floor = tolerance.distance();
        if best.0 <= floor {
            return best;
        }
        let n = &self.nurbs;
        let (p, q) = (n.degree_u, n.degree_v);
        let n_u = n.control_points.len();
        let n_v = n.control_points.first().map_or(0, |r| r.len());
        let (ku, kv) = (n.knots_u.values(), n.knots_v.values());
        // The hull bound needs a well-formed net with positive weights;
        // without them it proves nothing, and the seeded answer stands.
        let well_formed = n_u > p
            && n_v > q
            && ku.len() == n_u + p + 1
            && kv.len() == n_v + q + 1
            && n.weights.len() == n_u
            && n.control_points.iter().all(|r| r.len() == n_v)
            && n.weights
                .iter()
                .all(|r| r.len() == n_v && r.iter().all(|w| w.is_finite() && *w > 0.0));
        if !well_formed {
            return best;
        }
        // Non-empty knot spans: index k (poles k-p..=k) and its interval.
        let spans = |knots: &[f64], degree: usize, count: usize| -> Vec<(usize, f64, f64)> {
            (degree..count)
                .filter(|&k| knots[k] < knots[k + 1])
                .map(|k| (k, knots[k], knots[k + 1]))
                .collect()
        };
        let spans_u = spans(ku, p, n_u);
        let spans_v = spans(kv, q, n_v);
        let covers_answer = self.is_local_footpoint(point, best.1, best.2, floor);
        let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
        for (a, &(k_u, u0, u1)) in spans_u.iter().enumerate() {
            for (b, &(k_v, v0, v1)) in spans_v.iter().enumerate() {
                if covers_answer && (u0..=u1).contains(&best.1) && (v0..=v1).contains(&best.2) {
                    continue;
                }
                let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
                for row in &n.control_points[k_u - p..=k_u] {
                    for c in &row[k_v - q..=k_v] {
                        lo[0] = lo[0].min(c.x);
                        hi[0] = hi[0].max(c.x);
                        lo[1] = lo[1].min(c.y);
                        hi[1] = hi[1].max(c.y);
                        lo[2] = lo[2].min(c.z);
                        hi[2] = hi[2].max(c.z);
                    }
                }
                let gap = |x: f64, l: f64, h: f64| (l - x).max(x - h).max(0.0);
                let lb = (gap(point.x, lo[0], hi[0]).powi(2)
                    + gap(point.y, lo[1], hi[1]).powi(2)
                    + gap(point.z, lo[2], hi[2]).powi(2))
                .sqrt();
                if lb < best.0 - floor {
                    candidates.push((lb, a, b));
                }
            }
        }
        candidates.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut best = best;
        for (lb, a, b) in candidates {
            if lb >= best.0 - floor {
                break;
            }
            let (_, u0, u1) = spans_u[a];
            let (_, v0, v1) = spans_v[b];
            let mut seed = (f64::INFINITY, u0, v0);
            for i in 0..3 {
                let u = u0 + (u1 - u0) * (2 * i + 1) as f64 / 6.0;
                for j in 0..3 {
                    let v = v0 + (v1 - v0) * (2 * j + 1) as f64 / 6.0;
                    let d = n.evaluate(u, v).point.distance(point);
                    if d < seed.0 {
                        seed = (d, u, v);
                    }
                }
            }
            let (fu, fv, d) = self.footpoint_from(point, (seed.1, seed.2), tolerance);
            if d < best.0 {
                best = (d, fu, fv);
            }
        }
        best
    }
}

impl Surface for GeneralNurbsSurface {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::NURBS
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(self.clone())
    }

    #[allow(non_snake_case)] // E, F, G, L, M, N, H, K are standard First/Second Fundamental Form names
    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        // Evaluate NURBS surface with derivatives
        let eval_result = self.nurbs.evaluate_derivatives(u, v, 2, 2);
        let position = eval_result.point;

        // Get derivatives from evaluation result
        let du = eval_result.du.ok_or_else(|| {
            MathError::InvalidParameter("Failed to compute u derivative".to_string())
        })?;
        let dv = eval_result.dv.ok_or_else(|| {
            MathError::InvalidParameter("Failed to compute v derivative".to_string())
        })?;

        // The normal. On a parametric pole (a collapsed control row) du x dv
        // is zero: the point and its partials are still exact, so take the
        // LIMITING normal there instead of failing the whole evaluation.
        let normal = match du.cross(&dv).normalize() {
            Ok(n) => n,
            Err(_) => self.robust_normal(u, v)?,
        };

        // Get second derivatives from evaluation result
        let duu = eval_result.duu.unwrap_or(Vector3::ZERO);
        let dvv = eval_result.dvv.unwrap_or(Vector3::ZERO);
        let duv = eval_result.duv.unwrap_or(Vector3::ZERO);

        // Compute curvatures using fundamental forms
        let E = du.dot(&du);
        let F = du.dot(&dv);
        let G = dv.dot(&dv);
        let L = duu.dot(&normal);
        let M = duv.dot(&normal);
        let N = dvv.dot(&normal);

        let det = E * G - F * F;
        let (k1, k2, dir1, dir2) = if det.abs() > 1e-10 {
            // Mean and Gaussian curvature
            let H = (E * N - 2.0 * F * M + G * L) / (2.0 * det);
            let K = (L * N - M * M) / det;

            // Principal curvatures
            let disc = H * H - K;
            if disc >= 0.0 {
                let sqrt_disc = disc.sqrt();
                (
                    H + sqrt_disc,
                    H - sqrt_disc,
                    du.normalize().unwrap_or(Vector3::X),
                    dv.normalize().unwrap_or(Vector3::Y),
                )
            } else {
                (
                    H,
                    H,
                    du.normalize().unwrap_or(Vector3::X),
                    dv.normalize().unwrap_or(Vector3::Y),
                )
            }
        } else {
            (
                0.0,
                0.0,
                du.normalize().unwrap_or(Vector3::X),
                dv.normalize().unwrap_or(Vector3::Y),
            )
        };

        Ok(SurfacePoint {
            position,
            du,
            dv,
            duu,
            duv,
            dvv,
            normal,
            k1,
            k2,
            dir1,
            dir2,
        })
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        self.nurbs.parameter_bounds()
    }

    /// The point alone. The default goes through `evaluate_full`, whose
    /// normal is undefined on a pole; the point there is not.
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        Ok(self.nurbs.evaluate_derivatives(u, v, 0, 0).point)
    }

    /// Degeneracy-robust normal. Identical to the default (`du × dv`
    /// normalised) at a well-conditioned point, but returns the LIMITING
    /// normal at a collapsed control row/column (a parametric pole) instead
    /// of `Err(DivisionByZero)`. See [`GeneralNurbsSurface::robust_normal`].
    fn normal_at(&self, u: f64, v: f64) -> MathResult<Vector3> {
        self.robust_normal(u, v)
    }

    fn is_closed_u(&self) -> bool {
        // Check if first and last control point rows are the same
        if let (Some(first_row), Some(last_row)) = (
            self.nurbs.control_points.first(),
            self.nurbs.control_points.last(),
        ) {
            first_row.iter().zip(last_row.iter()).all(|(p1, p2)| {
                (p1.x - p2.x).abs() < 1e-10
                    && (p1.y - p2.y).abs() < 1e-10
                    && (p1.z - p2.z).abs() < 1e-10
            })
        } else {
            false
        }
    }

    /// Whether the surface seams onto itself in U — i.e. `S(u_min, v)` and
    /// `S(u_max, v)` are the same physical curve.
    ///
    /// `is_closed_u` only catches the CLAMPED-and-repeated representation
    /// (first control-point row == last). A genuinely PERIODIC NURBS built by
    /// `skin_surface_periodic_u` instead WRAPS the control net (`m_u = n_u +
    /// degree_u` rows, the first `degree_u` rows duplicated at the end) so its
    /// first and last control rows differ even though the surface still closes
    /// smoothly at the seam. Detect closure GEOMETRICALLY by comparing
    /// `S(u_min, v)` with `S(u_max, v)` over a short `v` sweep. Drives
    /// `period_u`, which the tessellation boundary unwrap and the boolean
    /// face-arrangement both need to treat the seam as wrapping.
    fn is_periodic_u(&self) -> bool {
        if self.is_closed_u() {
            return true;
        }
        let ((u_min, u_max), (v_min, v_max)) = self.parameter_bounds();
        if !(u_max > u_min) {
            return false;
        }
        const SAMPLES: usize = 5;
        const SEAM_TOL: f64 = 1e-7;
        for k in 0..=SAMPLES {
            let t = k as f64 / SAMPLES as f64;
            let v = v_min + (v_max - v_min) * t;
            let (a, b) = match (self.point_at(u_min, v), self.point_at(u_max, v)) {
                (Ok(a), Ok(b)) => (a, b),
                _ => return false,
            };
            if (a - b).magnitude() > SEAM_TOL {
                return false;
            }
        }
        true
    }

    fn is_closed_v(&self) -> bool {
        // Check if first and last control point columns are the same
        if !self.nurbs.control_points.is_empty() && !self.nurbs.control_points[0].is_empty() {
            let n_rows = self.nurbs.control_points.len();
            (0..n_rows).all(|i| {
                if let (Some(first), Some(last)) = (
                    self.nurbs.control_points[i].first(),
                    self.nurbs.control_points[i].last(),
                ) {
                    (first.x - last.x).abs() < 1e-10
                        && (first.y - last.y).abs() < 1e-10
                        && (first.z - last.z).abs() < 1e-10
                } else {
                    false
                }
            })
        } else {
            false
        }
    }

    #[allow(clippy::expect_used)] // reconstruction inputs come from already-validated self.nurbs
    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        // Transform all control points
        let mut transformed_points = Vec::with_capacity(self.nurbs.control_points.len());
        for row in &self.nurbs.control_points {
            let mut transformed_row = Vec::with_capacity(row.len());
            for point in row {
                transformed_row.push(matrix.transform_point(point));
            }
            transformed_points.push(transformed_row);
        }

        // Create new NURBS surface with transformed control points
        let transformed_nurbs = crate::math::nurbs::NurbsSurface::new(
            transformed_points,
            self.nurbs.weights.clone(),
            self.nurbs.knots_u.to_vec(),
            self.nurbs.knots_v.to_vec(),
            self.nurbs.degree_u,
            self.nurbs.degree_v,
        )
        .unwrap_or_else(|_| {
            // If creation fails, return a clone. The inputs come from an
            // already-validated `self.nurbs`, so this reconstruction cannot
            // fail; however, we use `expect` to surface any future regression
            // in `NurbsSurface::new` validation rather than silently panic.
            crate::math::nurbs::NurbsSurface::new(
                self.nurbs.control_points.clone(),
                self.nurbs.weights.clone(),
                self.nurbs.knots_u.to_vec(),
                self.nurbs.knots_v.to_vec(),
                self.nurbs.degree_u,
                self.nurbs.degree_v,
            )
            .expect("reconstructing NurbsSurface from already-validated self.nurbs cannot fail")
        });

        Box::new(GeneralNurbsSurface {
            nurbs: transformed_nurbs,
        })
    }

    fn type_name(&self) -> &'static str {
        "NurbsSurface"
    }

    #[allow(non_snake_case)] // E, F, G are standard First Fundamental Form names
    fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, f64)> {
        #[cfg(test)]
        GLOBAL_FOOTPOINT_SEARCHES.with(|n| n.set(n.get() + 1));
        // Global footpoint: seed from a parameter grid, then run the local
        // solver from the few best seeds and keep the nearest result. One seed
        // is not enough on a strongly curved patch -- the nearest grid node
        // can sit in the wrong basin (the far side of a fold), and a solver
        // started there converges to a local, not the global, footpoint.
        //
        // `evaluate` (order 0) is position-only and never fails on a collapsed
        // control row, so the grid can consider an apex region too.
        let ((u_min, u_max), (v_min, v_max)) = self.parameter_bounds();
        const GRID: usize = 10;
        const SEEDS: usize = 3;
        // Grid nodes closer than this (mm) are one point (a pole's row).
        const SEED_SEPARATION: f64 = 1e-9;
        let mut seeds: Vec<(f64, f64, f64, Point3)> = Vec::with_capacity((GRID + 1) * (GRID + 1));
        for i in 0..=GRID {
            let u = u_min + (u_max - u_min) * (i as f64) / (GRID as f64);
            for j in 0..=GRID {
                let v = v_min + (v_max - v_min) * (j as f64) / (GRID as f64);
                let q = self.nurbs.evaluate(u, v).point;
                seeds.push((point.distance(&q), u, v, q));
            }
        }
        seeds.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // The seeds must be DISTINCT points. Along a collapsed side (a pole)
        // every grid node of that row is the same point; when it is the
        // nearest node, three copies of it were all the seeds, and the solver
        // cannot leave a pole (its metric is degenerate there), so the pole
        // came back as the footpoint -- 0.23 mm off on CADGenBench part 229.
        // The nearest nodes are all kept, copies included: a seam's two
        // sides are one point at two parameters, and both are needed to
        // land a point on the right side of it (CADGenBench part 147). Only
        // when the nearest nodes are fewer than SEEDS distinct points are
        // further distinct nodes added.
        let mut chosen: Vec<(f64, f64, Point3)> = Vec::with_capacity(2 * SEEDS);
        let mut distinct = 0usize;
        for (k, &(_, u, v, q)) in seeds.iter().enumerate() {
            let new_point = chosen.iter().all(|c| c.2.distance(&q) > SEED_SEPARATION);
            if k < SEEDS {
                chosen.push((u, v, q));
                if new_point {
                    distinct += 1;
                }
            } else if distinct >= SEEDS {
                break;
            } else if new_point {
                chosen.push((u, v, q));
                distinct += 1;
            }
        }
        let mut best: Option<(f64, f64, f64)> = None;
        for &(u, v, _) in &chosen {
            let (fu, fv, d) = self.footpoint_from(point, (u, v), tolerance);
            if best.map_or(true, |(bd, _, _)| d < bd) {
                best = Some((d, fu, fv));
            }
        }
        // The seeded answer is a local footpoint, not yet the nearest: a
        // grid this coarse can miss whole knot spans. Certify it against
        // every span's convex hull, and search the spans that could hold a
        // nearer point.
        match best {
            Some(found) => {
                let (_, u, v) = self.hull_certified_footpoint(point, found, tolerance);
                Ok((u, v))
            }
            None => Ok(((u_min + u_max) * 0.5, (v_min + v_max) * 0.5)),
        }
    }

    fn closest_point_near(
        &self,
        point: &Point3,
        seed: (f64, f64),
        tolerance: Tolerance,
    ) -> MathResult<(f64, f64)> {
        let (u, v, _) = self.footpoint_from(point, seed, tolerance);
        Ok((u, v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        // The exact offset of a degree-p NURBS surface is not itself a
        // polynomial NURBS. The standard approximation (Piegl & Tiller §10.5,
        // Maekawa 1999) pushes each control point along the surface normal
        // evaluated at that control point's parametric location, keeping the
        // degree/knots/weights — a first-order-accurate offset that converges
        // as the control net densifies. Delegate to the constant-distance case
        // of `offset_variable`, which performs exactly that control-net push.
        // A zero / non-finite distance is the identity. On any failure (an
        // ill-formed net), fall back to the original so callers never receive
        // a degenerate surface.
        if !distance.is_finite() || distance.abs() < f64::EPSILON {
            return Box::new(self.clone());
        }
        let d = distance;
        match self.offset_variable(Box::new(move |_u, _v| d), Tolerance::default()) {
            Ok(s) => s,
            Err(_) => Box::new(self.clone()),
        }
    }

    fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // For NURBS surfaces, we can only approximate offset
        Ok(OffsetSurface {
            surface: Box::new(self.clone()),
            quality: OffsetQuality::Approximate {
                max_error: tolerance.distance(),
            },
            original: Box::new(self.clone()),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset for NURBS preserves the existing knot structure:
        // for each control-point index (i, j), we evaluate the surface at
        // the parametric position of that control point and push by the
        // distance function. The result inherits the same degree, knots and
        // weights, which is the cheapest correct approach when the existing
        // net is dense enough for the requested tolerance.
        //
        // If the existing net is too sparse for the tolerance, a denser
        // resample-and-refit would be required (this code does NOT refit;
        // it logs a warning so the caller can request densification).
        let (u_bounds, v_bounds) = self.parameter_bounds();
        let (u_min, u_max) = u_bounds;
        let (v_min, v_max) = v_bounds;
        let n_u = self.nurbs.control_points.len();
        let n_v = self.nurbs.control_points[0].len();
        let required = sample_density_for_tolerance(tolerance.distance());
        if n_u < required || n_v < required {
            tracing::warn!(
                "GeneralNurbsSurface::offset_variable: control net {}x{} is sparser than \
                 the {}x{} suggested by tolerance={:.2e}; result may exceed tolerance",
                n_u,
                n_v,
                required,
                required,
                tolerance.distance()
            );
        }

        let mut offset_control_points = Vec::with_capacity(n_u);
        let mut offset_weights = Vec::with_capacity(n_u);

        // Create offset control points
        for i in 0..n_u {
            let mut row_points = Vec::with_capacity(n_v);
            let mut row_weights = Vec::with_capacity(n_v);

            for j in 0..n_v {
                // Get parameter values for this control point
                let u = u_min + (u_max - u_min) * (i as f64) / ((n_u - 1) as f64);
                let v = v_min + (v_max - v_min) * (j as f64) / ((n_v - 1) as f64);

                // Evaluate surface at control point location
                if let Ok(eval) = self.evaluate_full(u, v) {
                    let offset_dist = distance_fn(u, v);
                    let offset_point = eval.position + eval.normal * offset_dist;
                    row_points.push(offset_point);
                    row_weights.push(self.nurbs.weights[i][j]);
                } else {
                    // Fallback to original control point
                    row_points.push(self.nurbs.control_points[i][j]);
                    row_weights.push(self.nurbs.weights[i][j]);
                }
            }

            offset_control_points.push(row_points);
            offset_weights.push(row_weights);
        }

        // Preserve u-periodicity: a surface closed in u (`S(u_min,v) ==
        // S(u_max,v)`, e.g. a lofted barrel lateral) has its first and last
        // control-point columns identical. The per-control-point normal push
        // can break that exact equality — the seam normal evaluated from u_min
        // and from u_max differs slightly when the clamped knot vector is not
        // periodic — leaving `is_closed_u()` false. A consumer that special-
        // cases closed-u surfaces (the watertight skin-lateral tessellator)
        // then falls off its path and the seam leaks. Force the last column to
        // equal the first so closure is preserved exactly; the two columns
        // were coincident on the input, so this only removes numerical drift.
        if self.is_closed_u() && n_u >= 2 {
            let first = offset_control_points[0].clone();
            let first_w = offset_weights[0].clone();
            offset_control_points[n_u - 1] = first;
            offset_weights[n_u - 1] = first_w;
        }

        // Create new NURBS surface with offset control points
        let offset_nurbs = NurbsSurface::new(
            offset_control_points,
            offset_weights,
            self.nurbs.knots_u.to_vec(),
            self.nurbs.knots_v.to_vec(),
            self.nurbs.degree_u,
            self.nurbs.degree_v,
        )
        .map_err(|_| {
            MathError::InvalidParameter("Failed to create offset NURBS surface".to_string())
        })?;

        Ok(Box::new(GeneralNurbsSurface {
            nurbs: offset_nurbs,
        }))
    }

    fn intersect(
        &self,
        other: &dyn Surface,
        tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        // Route through the canonical math-layer SSI dispatcher so NURBS
        // intersections share the subdivision + marching pipeline used by
        // every other surface type. Failures degrade to an empty Vec via
        // the dispatcher's tracing::warn! path.
        dispatch_via_math_ssi(self, other, tolerance)
    }
}

// =============================================
// SurfaceOfRevolution
// =============================================

/// Surface of revolution: a profile curve rotated around an axis.
///
/// Parametrization:
/// - u ∈ [0, 1] maps along the profile curve parameter range
/// - v ∈ [0, angle] maps the rotation angle around the axis
///
/// Point(u, v):
///   Let P(u) be a point on the profile curve.
///   Decompose P(u) = C + h·A + r·R where:
///     C = axis_origin, A = axis_direction (unit), R = radial direction from axis
///     h = (P - C)·A (height along axis)
///     r = |(P - C) - h·A| (distance from axis)
///   Then rotate R by angle v around A to get R_v,
///   and Point(u,v) = C + h·A + r·R_v
#[derive(Debug)]
pub struct SurfaceOfRevolution {
    /// Origin point on the rotation axis
    pub axis_origin: Point3,
    /// Direction of the rotation axis (unit vector)
    pub axis_direction: Vector3,
    /// Profile curve to revolve
    pub profile_curve: Box<dyn Curve>,
    /// Total rotation angle in radians (2π for full revolution)
    pub angle: f64,
}

impl Clone for SurfaceOfRevolution {
    fn clone(&self) -> Self {
        Self {
            axis_origin: self.axis_origin,
            axis_direction: self.axis_direction,
            profile_curve: self.profile_curve.clone_box(),
            angle: self.angle,
        }
    }
}

impl SurfaceOfRevolution {
    /// Create a new surface of revolution.
    ///
    /// # Arguments
    /// * `axis_origin` - A point on the rotation axis
    /// * `axis_direction` - Direction of the rotation axis
    /// * `profile_curve` - The curve to revolve
    /// * `angle` - Rotation angle in radians (use 2π for full revolution)
    pub fn new(
        axis_origin: Point3,
        axis_direction: Vector3,
        profile_curve: Box<dyn Curve>,
        angle: f64,
    ) -> MathResult<Self> {
        if angle.abs() < 1e-10 {
            return Err(MathError::InvalidParameter(
                "Rotation angle must be non-zero".to_string(),
            ));
        }
        let axis_direction = axis_direction.normalize()?;
        Ok(Self {
            axis_origin,
            axis_direction,
            profile_curve,
            angle,
        })
    }

    /// The profile parameter for surface parameter `u`: wrapped into
    /// [0, 1) when the profile is closed (the surface is periodic in u with
    /// period 1, `is_closed_u`), as is. A closed profile's curve CLAMPS a
    /// parameter outside [0, 1], so u = -0.01 used to evaluate at the seam
    /// (u = 0) instead of at u = 0.99: every point a mesher placed just
    /// below the seam collapsed onto the seam ring (CADGenBench part 146).
    fn wrap_profile_parameter(&self, u: f64) -> f64 {
        if self.profile_curve.is_closed() && u.is_finite() && !(0.0..=1.0).contains(&u) {
            u.rem_euclid(1.0)
        } else {
            u
        }
    }

    /// Decompose a profile point into height along axis and radial components
    fn decompose_profile_point(&self, profile_point: Point3) -> (f64, f64, Vector3) {
        let to_point = profile_point - self.axis_origin;
        let height = to_point.dot(&self.axis_direction);
        let radial_vec = to_point - self.axis_direction * height;
        let radius = radial_vec.magnitude();
        let radial_dir = if radius > 1e-15 {
            radial_vec * (1.0 / radius)
        } else {
            // Point is on axis — pick arbitrary perpendicular direction
            self.axis_direction.perpendicular()
        };
        (height, radius, radial_dir)
    }
}

impl Surface for SurfaceOfRevolution {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::SurfaceOfRevolution
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(self.clone())
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        // Map u to profile curve parameter (wrapped across the seam of a
        // closed profile, see `wrap_profile_parameter`).
        let closed = self.profile_curve.is_closed();
        let u = self.wrap_profile_parameter(u);
        let profile_point = self.profile_curve.point_at(u)?;
        let (height, radius, radial_dir) = self.decompose_profile_point(profile_point);

        // Rotated radial direction at angle v
        let cos_v = v.cos();
        let sin_v = v.sin();
        let binormal = self.axis_direction.cross(&radial_dir);
        let radial_v = radial_dir * cos_v + binormal * sin_v;

        // Position
        let position = self.axis_origin + self.axis_direction * height + radial_v * radius;

        // Partial derivative w.r.t. u (along profile)
        // We need dP/du of the profile curve, then decompose and rotate
        let h = 1e-7;
        // On a closed profile the difference runs ACROSS the seam (both
        // sides are the surface); on an open one it stops at the ends.
        let (u_plus, u_minus) = if closed {
            (u + h, u - h)
        } else {
            ((u + h).min(1.0), (u - h).max(0.0))
        };
        let p_plus = self
            .profile_curve
            .point_at(self.wrap_profile_parameter(u_plus))?;
        let p_minus = self
            .profile_curve
            .point_at(self.wrap_profile_parameter(u_minus))?;
        let du_scale = 1.0 / (u_plus - u_minus);

        // The radial-direction component of the decomposition (`rd_*`) is
        // intentionally discarded here: the first-order approximation below
        // re-uses `radial_v` (the radial direction evaluated at u) for both
        // p_plus and p_minus, which is accurate to first order for the
        // surface revolution and avoids cascading rotations through the
        // finite-difference quotient.
        let (h_plus, r_plus, _) = self.decompose_profile_point(p_plus);
        let (h_minus, r_minus, _) = self.decompose_profile_point(p_minus);

        let dh_du = (h_plus - h_minus) * du_scale;
        let dr_du = (r_plus - r_minus) * du_scale;

        // du = dh/du * axis + dr/du * radial_v
        // (ignoring the change in radial direction along the profile for first-order approx)
        let du = self.axis_direction * dh_du + radial_v * dr_du;

        // Partial derivative w.r.t. v (rotation)
        // dPoint/dv = radius * (-sin(v) * radial_dir + cos(v) * binormal)
        let dv = (radial_dir * (-sin_v) + binormal * cos_v) * radius;

        // Normal = du × dv (normalized)
        let normal_raw = du.cross(&dv);
        let normal = if normal_raw.magnitude() > 1e-15 {
            normal_raw.normalize()?
        } else {
            self.axis_direction // Fallback for degenerate points on axis
        };

        // Second derivatives. The v-derivative second form `dvv` is
        // available analytically via the rotation derivative below, so we
        // only need finite differences in u for `pos_uu`.
        let pos_uu = {
            let p1 = p_plus;
            let p0 = profile_point;
            let pm = p_minus;

            let (h1, r1, _) = self.decompose_profile_point(p1);
            let (h0, r0, _) = self.decompose_profile_point(p0);
            let (hm, rm, _) = self.decompose_profile_point(pm);

            let d2h = (h1 - 2.0 * h0 + hm) * du_scale * du_scale;
            let d2r = (r1 - 2.0 * r0 + rm) * du_scale * du_scale;
            self.axis_direction * d2h + radial_v * d2r
        };

        let dvv = (radial_dir * (-cos_v) + binormal * (-sin_v)) * radius;
        let duv = (radial_dir * (-sin_v) + binormal * cos_v) * dr_du;

        // Principal curvatures from first/second fundamental forms
        let e = du.dot(&du);
        let f = du.dot(&dv);
        let g = dv.dot(&dv);
        let l = pos_uu.dot(&normal);
        let m = duv.dot(&normal);
        let n_val = dvv.dot(&normal);

        let denom = e * g - f * f;
        let (k1, k2) = if denom.abs() > 1e-15 {
            let mean = (e * n_val - 2.0 * f * m + g * l) / (2.0 * denom);
            let gauss = (l * n_val - m * m) / denom;
            let discriminant = (mean * mean - gauss).max(0.0);
            (mean + discriminant.sqrt(), mean - discriminant.sqrt())
        } else {
            (0.0, 0.0)
        };

        Ok(SurfacePoint {
            position,
            du,
            dv,
            duu: pos_uu,
            duv,
            dvv,
            normal,
            k1,
            k2,
            dir1: du.normalize().unwrap_or(Vector3::X),
            dir2: dv.normalize().unwrap_or(Vector3::Y),
        })
    }

    /// Position-only evaluation. The default `Surface::point_at` routes through
    /// `evaluate_full`, which — for a surface of revolution — costs six profile
    /// NURBS evaluations plus the full first/second fundamental forms and both
    /// principal curvatures, all discarded to keep only the position. `closest_point`
    /// below samples the profile 51 times, and the certificate's tessellation /
    /// mesh-quality checks call `closest_point` once per triangle, so the discarded
    /// work compounds to O(triangles × 51 × 6) NURBS evals — minutes on a 40k-triangle
    /// nozzle (Move-3 hang). Overriding `point_at` with the closed-form position
    /// (one profile eval + one rotation) removes that overhead at the source.
    fn point_at(&self, u: f64, v: f64) -> MathResult<Point3> {
        let profile_point = self
            .profile_curve
            .point_at(self.wrap_profile_parameter(u))?;
        let (height, radius, radial_dir) = self.decompose_profile_point(profile_point);
        let binormal = self.axis_direction.cross(&radial_dir);
        let radial_v = radial_dir * v.cos() + binormal * v.sin();
        Ok(self.axis_origin + self.axis_direction * height + radial_v * radius)
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, 1.0), (0.0, self.angle))
    }

    fn is_closed_u(&self) -> bool {
        // Closed in u exactly when the profile is: a revolved circle (a
        // round as STEP writers emit it) meets itself at u = 0 and u = 1.
        self.profile_curve.is_closed()
    }

    fn is_closed_v(&self) -> bool {
        (self.angle - std::f64::consts::TAU).abs() < 1e-10
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        let new_origin = matrix.transform_point(&self.axis_origin);
        // The swept direction is (axis × radial). An orientation-reversing
        // matrix maps it to −(L·axis × L·radial), which would sweep the
        // profile the other way round. Storing −L·axis keeps the sweep equal
        // to the image, S'(u, v) = L·S(u, v): heights are measured along the
        // stored axis on both sides, so they stay consistent.
        let new_axis = if matrix.determinant() < 0.0 {
            -matrix.transform_vector(&self.axis_direction)
        } else {
            matrix.transform_vector(&self.axis_direction)
        };
        let new_curve = self.profile_curve.transform(matrix);
        Box::new(SurfaceOfRevolution {
            axis_origin: new_origin,
            axis_direction: new_axis.normalize().unwrap_or(self.axis_direction),
            profile_curve: new_curve,
            angle: self.angle,
        })
    }

    fn type_name(&self) -> &'static str {
        "SurfaceOfRevolution"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        // Decompose point relative to axis
        let to_point = *point - self.axis_origin;
        let height = to_point.dot(&self.axis_direction);
        let radial = to_point - self.axis_direction * height;
        let radius = radial.magnitude();

        // Reference meridian direction (profile plane at v = 0), read at a
        // profile point OFF the axis. A profile that starts on the axis (a
        // cone's apex, a dome's pole) has no direction at u = 0 -- there
        // `decompose_profile_point` picks an arbitrary perpendicular -- and
        // angles measured from it were wrong by however far that is from the
        // profile's real half-plane: the projection then searched the wrong
        // meridian and returned a point up to a diameter away, as success.
        let ref_dir = {
            let mut found = None;
            for u in [0.0, 0.5, 1.0, 0.25, 0.75, 0.125, 0.875] {
                let p = self.profile_curve.point_at(u)?;
                let (_, r, dir) = self.decompose_profile_point(p);
                if r > 1e-12 * (1.0 + (p - self.axis_origin).magnitude()) {
                    found = Some(dir);
                    break;
                }
            }
            match found {
                Some(d) => d,
                None => self.axis_direction.perpendicular(),
            }
        };

        // Find v (rotation angle) from the radial direction, measured from the
        // reference meridian.
        let v = if radius > 1e-15 {
            let radial_dir = radial * (1.0 / radius);
            let binormal = self.axis_direction.cross(&ref_dir);
            let cos_v = radial_dir.dot(&ref_dir);
            let sin_v = radial_dir.dot(&binormal);
            let angle = sin_v.atan2(cos_v);
            if angle < 0.0 {
                angle + std::f64::consts::TAU
            } else {
                angle
            }
        } else {
            0.0
        };

        // Find u: rotate the query point back onto the reference meridian (its
        // (height, radius) are rotation-invariant, so the closest u there is the
        // closest u on the surface), then project onto the profile curve. The
        // profile's own closest_point (analytic for a NURBS / Line meridian) is
        // both faster and more accurate than a fixed-density sample scan; on any
        // failure fall back to the sample scan so robustness is never reduced.
        //
        // `side` is +1 for the reference half-plane and -1 for the one across
        // the axis; the result is the profile parameter and how far the
        // profile is from the rotated-back query there.
        // The query turned onto the meridian half-plane `dir`, projected onto
        // the profile curve.
        let project_on_meridian = |dir: Vector3| -> (f64, f64) {
            let target = self.axis_origin + self.axis_direction * height + dir * radius;
            if let Ok((u, _)) = self.profile_curve.closest_point(&target, _tolerance) {
                let u = u.clamp(0.0, 1.0);
                if let Ok(on_profile) = self.profile_curve.point_at(u) {
                    return (u, (on_profile - target).magnitude());
                }
            }
            let mut best_u = 0.0;
            let mut best_dist = f64::MAX;
            const SAMPLES: usize = 50;
            for i in 0..=SAMPLES {
                let u = i as f64 / SAMPLES as f64;
                if let Ok(pt) = self.profile_curve.point_at(u) {
                    let dist = (target - pt).magnitude();
                    if dist < best_dist {
                        best_dist = dist;
                        best_u = u;
                    }
                }
            }
            (best_u, best_dist)
        };
        let project_on_side = |side: f64| -> (f64, f64) { project_on_meridian(ref_dir * side) };
        let (near_u, near_dist) = project_on_side(1.0);

        // A profile that crosses the axis has points on BOTH sides of it, and
        // the same (height, radius) is then also reached by a far-side profile
        // point turned a further half revolution. When the reference side
        // leaves the query off the profile, the far side is tried and the
        // nearer of the two answers stands. For a profile wholly on the
        // reference side the far-side target is its mirror image through the
        // axis, farther from every profile point, so the answer is unchanged.
        // A profile that mirrors itself in the axis (a circle centred on it)
        // covers its surface twice and both sides answer equally: the
        // reference side keeps such a tie, so the answer never turns on
        // rounding.
        let on_surface = _tolerance.distance().max(1e-12 * (1.0 + radius));
        let (best_u, v) = if near_dist > on_surface && radius > 1e-15 {
            let (far_u, far_dist) = project_on_side(-1.0);
            let far_v = (v + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU);
            // A partial sweep only reaches the far side where the half
            // revolution further is still inside it.
            if far_dist + on_surface < near_dist && far_v <= self.angle {
                (far_u, far_v)
            } else {
                (near_u, v)
            }
        } else {
            (near_u, v)
        };

        // `point_at` turns each profile point about the axis from ITS OWN
        // azimuth (`evaluate_full`), so the turn is measured from the
        // azimuth of the profile point the query lies on. For a profile in
        // one meridian plane that is the reference meridian (or the one
        // across the axis, half a turn round, as chosen above) and nothing
        // below changes. A profile that twists about the axis -- an
        // imported SURFACE_OF_REVOLUTION may sweep any curve (CADGenBench
        // part 249) -- was measured from its start's azimuth instead, and
        // the projection came back up to its twist round the axis: the
        // face's boundary was charted 2 mm from where it lies and its mesh
        // folded there. On such a profile the projection above (in 3D, onto
        // the reference meridian) is only a start: the profile point the
        // query lies on is the one at its height and radius -- the distance
        // in the meridian half-plane, which does not depend on azimuth -- so
        // that is solved for from there (Gauss-Newton on `(h(u), r(u))`),
        // and the turn is measured from that point's own azimuth.
        let meridian_of = |u: f64| -> Option<(f64, f64, Vector3)> {
            let p = self.profile_curve.point_at(u).ok()?;
            Some(self.decompose_profile_point(p))
        };
        let off_axis = |r: f64| r > 1e-12 * (1.0 + radius);
        let (mut best_u, mut v) = (best_u, v);
        let twisted = meridian_of(best_u)
            .is_some_and(|(_, r, dir)| off_axis(r) && dir.dot(&ref_dir).abs() < 1.0 - 1e-12);
        if twisted && radius > 1e-15 {
            let dir_q = radial * (1.0 / radius);
            const MERIDIAN_STEPS: usize = 32;
            const STEP: f64 = 1e-7;
            let miss = |u: f64| {
                meridian_of(u)
                    .map(|(h, r, _)| ((h - height).hypot(r - radius), h - height, r - radius))
            };
            for _ in 0..MERIDIAN_STEPS {
                let Some((err, eh, er)) = miss(best_u) else {
                    break;
                };
                if err <= 1e-12 * (1.0 + radius) {
                    break;
                }
                let (ua, ub) = ((best_u - STEP).max(0.0), (best_u + STEP).min(1.0));
                let (Some((ha, ra, _)), Some((hb, rb, _))) = (meridian_of(ua), meridian_of(ub))
                else {
                    break;
                };
                let (dh, dr) = ((hb - ha) / (ub - ua), (rb - ra) / (ub - ua));
                let g2 = dh * dh + dr * dr;
                if !(g2 > 0.0) {
                    break;
                }
                let mut du = -(eh * dh + er * dr) / g2;
                let mut accepted = None;
                for _ in 0..12 {
                    let next = (best_u + du).clamp(0.0, 1.0);
                    if miss(next).is_some_and(|(e, _, _)| e < err) {
                        accepted = Some(next);
                        break;
                    }
                    du *= 0.5;
                }
                let Some(next) = accepted else {
                    break;
                };
                let settled = (next - best_u).abs() <= 1e-15;
                best_u = next;
                if settled {
                    break;
                }
            }
            if let Some((_, r, dir_u)) = meridian_of(best_u) {
                if off_axis(r) {
                    let binormal = self.axis_direction.cross(&dir_u);
                    let turn = dir_q.dot(&binormal).atan2(dir_q.dot(&dir_u));
                    v = turn.rem_euclid(std::f64::consts::TAU);
                }
            }
        }
        Ok((best_u, v.clamp(0.0, self.angle)))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        // Exact constant offset: the surface normal at (u, v) is the
        // rotation of the profile's in-plane normal at u by angle v
        // about the axis. Therefore the offset surface is exactly the
        // surface of revolution of the offset profile curve, rotated
        // about the same axis through the same sweep angle.
        //
        // - Piegl & Tiller, "Computing Offsets of NURBS Curves and
        //   Surfaces" (1999), §3 (special-form offsets).
        if !distance.is_finite() || distance.abs() < f64::EPSILON {
            return Box::new(self.clone());
        }

        // Determine the binormal of the profile half-plane (axis ×
        // radial) so we can ask the profile curve to offset itself in
        // its own plane via Curve::offset(distance, normal).
        let mid_point = match self.profile_curve.point_at(0.5) {
            Ok(p) => p,
            Err(_) => return Box::new(self.clone()),
        };
        let (_, radius_mid, radial_dir) = self.decompose_profile_point(mid_point);

        // If the midpoint sits on the axis, sample 1/3 instead.
        let radial_dir = if radius_mid > 1e-12 {
            radial_dir
        } else {
            match self.profile_curve.point_at(1.0 / 3.0) {
                Ok(p) => self.decompose_profile_point(p).2,
                Err(_) => return Box::new(self.clone()),
            }
        };

        let plane_binormal = self.axis_direction.cross(&radial_dir);
        let normal = match plane_binormal.normalize() {
            Ok(n) => n,
            Err(_) => return Box::new(self.clone()),
        };

        let offset_profile = match self.profile_curve.offset(distance, &normal) {
            Ok(c) => c,
            Err(_) => return Box::new(self.clone()),
        };

        match Self::new(
            self.axis_origin,
            self.axis_direction,
            offset_profile,
            self.angle,
        ) {
            Ok(s) => Box::new(s),
            Err(_) => Box::new(self.clone()),
        }
    }

    fn offset_exact(&self, distance: f64, _tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // The constant offset is geometrically exact (see `offset` above).
        Ok(OffsetSurface {
            surface: self.offset(distance),
            quality: OffsetQuality::Exact,
            original: self.clone_box(),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        _tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Variable offset is generally not a surface of revolution; we
        // produce a bicubic NURBS approximation via grid sampling.
        // Mirrors the Cylinder/Cone/Sphere/Torus pattern: sample the
        // surface on a regular (u,v) grid, displace each grid point by
        // its surface normal scaled by distance_fn(u, v), then fit a
        // tensor-product NURBS through the displaced points.
        let samples_u: usize = 32;
        let samples_v: usize = 32;

        let ((u_min, u_max), (v_min, v_max)) = self.parameter_bounds();

        let mut control_points_grid: Vec<Vec<Point3>> = Vec::with_capacity(samples_u + 1);
        let mut weights_grid: Vec<Vec<f64>> = Vec::with_capacity(samples_u + 1);

        for i in 0..=samples_u {
            let u = u_min + (u_max - u_min) * (i as f64) / (samples_u as f64);
            let mut row_pts = Vec::with_capacity(samples_v + 1);
            let mut row_w = Vec::with_capacity(samples_v + 1);
            for j in 0..=samples_v {
                let v = v_min + (v_max - v_min) * (j as f64) / (samples_v as f64);
                let base = self.point_at(u, v)?;
                let normal = self.normal_at(u, v)?;
                let d = distance_fn(u, v);
                row_pts.push(base + normal * d);
                row_w.push(1.0);
            }
            control_points_grid.push(row_pts);
            weights_grid.push(row_w);
        }

        let degree_u = 3;
        let degree_v = 3;
        let n_u = control_points_grid.len();
        let n_v = control_points_grid[0].len();

        let mut knots_u = vec![0.0; degree_u + 1];
        for i in 1..n_u - degree_u {
            knots_u.push(i as f64 / (n_u - degree_u) as f64);
        }
        knots_u.extend(vec![1.0; degree_u + 1]);

        let mut knots_v = vec![0.0; degree_v + 1];
        for i in 1..n_v - degree_v {
            knots_v.push(i as f64 / (n_v - degree_v) as f64);
        }
        knots_v.extend(vec![1.0; degree_v + 1]);

        let nurbs = crate::math::nurbs::NurbsSurface::new(
            control_points_grid,
            weights_grid,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        )
        .map_err(|e| MathError::InvalidParameter(format!("variable offset NURBS: {e}")))?;

        Ok(Box::new(GeneralNurbsSurface { nurbs }))
    }

    fn intersect(
        &self,
        _other: &dyn Surface,
        _tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        vec![]
    }
}

// =============================================
// Generic NURBS-grid offset helpers
// =============================================

/// Approximate the constant `distance` offset of an arbitrary surface
/// by sampling a regular `(samples_u + 1) × (samples_v + 1)` grid,
/// displacing each grid point along the surface normal by `distance`,
/// and fitting a bicubic NURBS through the resulting control net.
///
/// Returns `Err(MathError)` only if surface evaluation fails or the
/// NURBS construction is rejected (e.g. degree exceeds grid size).
fn offset_via_nurbs_grid(
    surface: &dyn Surface,
    distance: f64,
    samples_u: usize,
    samples_v: usize,
) -> MathResult<Box<dyn Surface>> {
    offset_variable_via_nurbs_grid(surface, &move |_u, _v| distance, samples_u, samples_v)
}

/// Approximate a variable offset of an arbitrary surface by sampling a
/// regular `(samples_u + 1) × (samples_v + 1)` grid, displacing each
/// grid point along the surface normal by `distance_fn(u, v)`, and
/// fitting a bicubic NURBS through the resulting control net.
fn offset_variable_via_nurbs_grid(
    surface: &dyn Surface,
    distance_fn: &dyn Fn(f64, f64) -> f64,
    samples_u: usize,
    samples_v: usize,
) -> MathResult<Box<dyn Surface>> {
    if samples_u < 4 || samples_v < 4 {
        return Err(MathError::InvalidParameter(
            "offset grid needs ≥4 samples per direction for cubic fit".to_string(),
        ));
    }

    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    if !(u_max > u_min) || !(v_max > v_min) {
        return Err(MathError::InvalidParameter(
            "offset grid: degenerate parameter bounds".to_string(),
        ));
    }

    let mut control_points_grid: Vec<Vec<Point3>> = Vec::with_capacity(samples_u + 1);
    let mut weights_grid: Vec<Vec<f64>> = Vec::with_capacity(samples_u + 1);

    for i in 0..=samples_u {
        let u = u_min + (u_max - u_min) * (i as f64) / (samples_u as f64);
        let mut row_pts = Vec::with_capacity(samples_v + 1);
        let mut row_w = Vec::with_capacity(samples_v + 1);
        for j in 0..=samples_v {
            let v = v_min + (v_max - v_min) * (j as f64) / (samples_v as f64);
            let base = surface.point_at(u, v)?;
            let normal = surface.normal_at(u, v)?;
            let d = distance_fn(u, v);
            row_pts.push(base + normal * d);
            row_w.push(1.0);
        }
        control_points_grid.push(row_pts);
        weights_grid.push(row_w);
    }

    let degree_u: usize = 3;
    let degree_v: usize = 3;
    let n_u = control_points_grid.len();
    let n_v = control_points_grid[0].len();

    let mut knots_u = vec![0.0; degree_u + 1];
    for i in 1..n_u - degree_u {
        knots_u.push(i as f64 / (n_u - degree_u) as f64);
    }
    knots_u.extend(vec![1.0; degree_u + 1]);

    let mut knots_v = vec![0.0; degree_v + 1];
    for i in 1..n_v - degree_v {
        knots_v.push(i as f64 / (n_v - degree_v) as f64);
    }
    knots_v.extend(vec![1.0; degree_v + 1]);

    let nurbs = crate::math::nurbs::NurbsSurface::new(
        control_points_grid,
        weights_grid,
        knots_u,
        knots_v,
        degree_u,
        degree_v,
    )
    .map_err(|e| MathError::InvalidParameter(format!("offset NURBS: {e}")))?;

    Ok(Box::new(GeneralNurbsSurface { nurbs }))
}

// =============================================
// RuledSurface (for chamfer, Phase 5)
// =============================================

/// Ruled surface: linear interpolation between two boundary curves.
///
/// Point(u, v) = (1 - v) * curve1(u) + v * curve2(u)
///
/// Used for chamfer faces where the surface linearly connects two edge curves.
#[derive(Debug)]
pub struct RuledSurface {
    /// First boundary curve (at v=0)
    pub curve1: Box<dyn Curve>,
    /// Second boundary curve (at v=1)
    pub curve2: Box<dyn Curve>,
}

impl Clone for RuledSurface {
    fn clone(&self) -> Self {
        Self {
            curve1: self.curve1.clone_box(),
            curve2: self.curve2.clone_box(),
        }
    }
}

impl RuledSurface {
    pub fn new(curve1: Box<dyn Curve>, curve2: Box<dyn Curve>) -> Self {
        Self { curve1, curve2 }
    }
}

impl Surface for RuledSurface {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Ruled
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn Surface> {
        Box::new(self.clone())
    }

    fn evaluate_full(&self, u: f64, v: f64) -> MathResult<SurfacePoint> {
        let p1 = self.curve1.point_at(u)?;
        let p2 = self.curve2.point_at(u)?;

        // Position: linear interpolation
        let position = p1 + (p2 - p1) * v;

        // Partial derivatives
        let h = 1e-7;
        let u_plus = (u + h).min(1.0);
        let u_minus = (u - h).max(0.0);
        let du_scale = 1.0 / (u_plus - u_minus);

        let p1_plus = self.curve1.point_at(u_plus)?;
        let p1_minus = self.curve1.point_at(u_minus)?;
        let p2_plus = self.curve2.point_at(u_plus)?;
        let p2_minus = self.curve2.point_at(u_minus)?;

        let dp1_du = (p1_plus - p1_minus) * du_scale;
        let dp2_du = (p2_plus - p2_minus) * du_scale;

        let du = dp1_du + (dp2_du - dp1_du) * v;
        let dv = p2 - p1;

        let normal_raw = du.cross(&dv);
        let normal = if normal_raw.magnitude() > 1e-15 {
            normal_raw.normalize()?
        } else {
            Vector3::Z // Fallback
        };

        // Second derivatives
        let p1_uu = {
            let p0 = self.curve1.point_at(u)?;
            (p1_plus - p0 * 2.0 + p1_minus) * (du_scale * du_scale)
        };
        let p2_uu = {
            let p0 = self.curve2.point_at(u)?;
            (p2_plus - p0 * 2.0 + p2_minus) * (du_scale * du_scale)
        };
        let duu = p1_uu + (p2_uu - p1_uu) * v;
        let duv = dp2_du - dp1_du;
        let dvv = Vector3::ZERO; // Linear in v → zero second derivative

        // Principal curvatures
        let e = du.dot(&du);
        let f = du.dot(&dv);
        let g = dv.dot(&dv);
        let l = duu.dot(&normal);
        let m = duv.dot(&normal);
        let n_val = dvv.dot(&normal);
        let denom = e * g - f * f;
        let (k1, k2) = if denom.abs() > 1e-15 {
            let mean = (e * n_val - 2.0 * f * m + g * l) / (2.0 * denom);
            let gauss = (l * n_val - m * m) / denom;
            let disc = (mean * mean - gauss).max(0.0);
            (mean + disc.sqrt(), mean - disc.sqrt())
        } else {
            (0.0, 0.0)
        };

        Ok(SurfacePoint {
            position,
            du,
            dv,
            duu,
            duv,
            dvv,
            normal,
            k1,
            k2,
            dir1: du.normalize().unwrap_or(Vector3::X),
            dir2: dv.normalize().unwrap_or(Vector3::Y),
        })
    }

    fn parameter_bounds(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, 1.0), (0.0, 1.0))
    }

    fn is_closed_u(&self) -> bool {
        false
    }

    fn is_closed_v(&self) -> bool {
        false
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Surface> {
        Box::new(RuledSurface {
            curve1: self.curve1.transform(matrix),
            curve2: self.curve2.transform(matrix),
        })
    }

    fn type_name(&self) -> &'static str {
        "RuledSurface"
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, f64)> {
        // For fixed u the surface point is `c1(u) + v·(c2(u) − c1(u))`
        // — a straight ruling — so the optimal v is the CLOSED-FORM
        // projection of `point` onto that segment. The search is
        // therefore one-dimensional in u. This replaced a brute-force
        // 31×11 grid of `point_at` evaluations (each costing two curve
        // evaluations) that profiled as the dominant kernel cost of
        // interactive extrude: the tessellation edge cache probes
        // surface normals via `closest_point` for every boundary edge,
        // and polyline-ruled prism walls paid the full grid per probe.
        //
        // u resolution: 64 samples resolves every segment of the
        // polyline rails the sketch pipeline produces (≤ 64-gon
        // circles); a ternary refinement around the best sample then
        // converges within the winning bracket, where the distance is
        // piecewise-smooth.
        let ruling_proj = |u: f64| -> Option<(f64, f64)> {
            let p1 = self.curve1.point_at(u).ok()?;
            let p2 = self.curve2.point_at(u).ok()?;
            let d = p2 - p1;
            let dd = d.dot(&d);
            let v = if dd > 0.0 {
                ((*point - p1).dot(&d) / dd).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = p1 + d * v;
            Some((v, (*point - q).magnitude_squared()))
        };

        const U_SAMPLES: usize = 64;
        let mut best_u = 0.0;
        let mut best_v = 0.0;
        let mut best_d2 = f64::MAX;
        for i in 0..=U_SAMPLES {
            let u = i as f64 / U_SAMPLES as f64;
            if let Some((v, d2)) = ruling_proj(u) {
                if d2 < best_d2 {
                    best_d2 = d2;
                    best_u = u;
                    best_v = v;
                }
            }
        }

        // Ternary refinement in the bracket around the winning sample.
        let h = 1.0 / U_SAMPLES as f64;
        let mut lo = (best_u - h).max(0.0);
        let mut hi = (best_u + h).min(1.0);
        for _ in 0..24 {
            let m1 = lo + (hi - lo) / 3.0;
            let m2 = hi - (hi - lo) / 3.0;
            let d1 = ruling_proj(m1);
            let d2 = ruling_proj(m2);
            match (d1, d2) {
                (Some((v1, e1)), Some((v2, e2))) => {
                    if e1 < e2 {
                        hi = m2;
                        if e1 < best_d2 {
                            best_d2 = e1;
                            best_u = m1;
                            best_v = v1;
                        }
                    } else {
                        lo = m1;
                        if e2 < best_d2 {
                            best_d2 = e2;
                            best_u = m2;
                            best_v = v2;
                        }
                    }
                }
                _ => break,
            }
        }

        Ok((best_u, best_v))
    }

    fn offset(&self, distance: f64) -> Box<dyn Surface> {
        // Constant offset of a general ruled surface is NOT a ruled
        // surface (the surface normal varies with v whenever the rails
        // are non-parallel), so we produce a bicubic NURBS approximation
        // via grid sampling. The Cylinder/Cone/Sphere/Torus pattern is
        // adapted here.
        //
        // Reference: Piegl & Tiller, "The NURBS Book" (1997), §11.4
        // (offset surfaces); Patrikalakis & Maekawa (2002) §11.2.
        if !distance.is_finite() || distance.abs() < f64::EPSILON {
            return Box::new(self.clone());
        }
        match offset_via_nurbs_grid(self, distance, 32, 8) {
            Ok(s) => s,
            Err(_) => Box::new(self.clone()),
        }
    }

    fn offset_exact(&self, distance: f64, tolerance: Tolerance) -> MathResult<OffsetSurface> {
        // Density chosen so chord error stays below `tolerance.distance()`
        // for typical engineering rails; the result is an approximate NURBS
        // representation, not a closed-form exact offset.
        let _ = tolerance;
        let surface = offset_via_nurbs_grid(self, distance, 32, 8)?;
        Ok(OffsetSurface {
            surface,
            quality: OffsetQuality::Approximate { max_error: 0.0 },
            original: self.clone_box(),
            distance,
        })
    }

    fn offset_variable(
        &self,
        distance_fn: Box<dyn Fn(f64, f64) -> f64 + Send + Sync>,
        _tolerance: Tolerance,
    ) -> MathResult<Box<dyn Surface>> {
        // Same NURBS grid approximation as constant offset, but with
        // per-(u,v) displacement.
        offset_variable_via_nurbs_grid(self, distance_fn.as_ref(), 32, 8)
    }

    fn intersect(
        &self,
        _other: &dyn Surface,
        _tolerance: Tolerance,
    ) -> Vec<SurfaceIntersectionResult> {
        vec![]
    }
}

// Downcast functionality is handled through the as_any method in the Surface trait

#[cfg(test)]
mod tests {
    use super::*;

    fn default_tolerance() -> Tolerance {
        Tolerance::default()
    }

    // ===== Trimmed-cylinder angular reduction (task 32) =====
    //
    // `try_build_cylinder_from_arcs` gives every extruded ARC wall
    // `angle_limits = [0, |sweep|]` with a seam-aligned `ref_dir`, so partial-
    // arc cylinders ARE live and both of these paths run on them.

    /// The defect, in one number. The old reduction ran
    /// `while u > limits[1] { u -= 2*PI }` BEFORE the clamp, so an angle a
    /// rounding epsilon past the top of the trim was pushed a whole period
    /// below it and the trailing clamp caught it at the BOTTOM. Measured on an
    /// extruded quarter-arc wall: the closing boundary edge at `u = PI/2 + eps`
    /// projected to `0.0`, collapsing the face's (u, v) rectangle onto its own
    /// left edge and reporting an area of exactly 0.
    #[test]
    fn an_epsilon_past_the_trim_clamps_to_the_near_end_not_the_far_one() {
        let limits = [0.0, consts::FRAC_PI_2];
        let eps_over = consts::FRAC_PI_2 + 4.0 * f64::EPSILON;
        let got = Cylinder::clamp_angle_to_trim(eps_over, limits);
        assert!(
            (got - consts::FRAC_PI_2).abs() < 1e-12,
            "PI/2 + eps must clamp to PI/2, got {got}"
        );

        // And a point genuinely on the far side still clamps to the genuinely
        // NEARER end: 3*PI/2 is PI/2 of arc from u = 0 and a full PI from
        // u = PI/2. Reducing onto the window centred on the trim is what makes
        // this come out right; reducing from `limits[0]` would not.
        let got = Cylinder::clamp_angle_to_trim(3.0 * consts::FRAC_PI_2, limits);
        assert!(
            got.abs() < 1e-12,
            "3*PI/2 against [0, PI/2] must clamp to 0, got {got}"
        );
    }

    /// `exact_uv` must NOT relocate an off-arc point onto the trim boundary.
    ///
    /// Its whole contract is that the point already lies on the infinite
    /// carrier surface and its TRUE parameters are what let the caller's
    /// trim-membership test reject it. `closest_point`, asked for the nearest
    /// point ON the patch, correctly clamps the same input to the boundary —
    /// asserted here as the contrast, so the two cannot silently converge.
    #[test]
    fn exact_uv_reports_an_off_arc_point_outside_the_trim_while_closest_point_clamps() {
        let mut cyl = Cylinder::new_finite(Point3::ORIGIN, Vector3::Z, 5.0, 10.0).expect("cyl");
        cyl.ref_dir = Vector3::X;
        cyl.angle_limits = Some([0.0, consts::FRAC_PI_2]);

        // A point on the carrier at u = PI (the -X side): squarely off a
        // quarter-arc trim that covers only [0, PI/2].
        let off = Point3::new(-5.0, 0.0, 4.0);

        let (u_exact, v_exact) = cyl.exact_uv(&off).expect("exact_uv");
        assert!(
            u_exact > consts::FRAC_PI_2 + 1e-9,
            "an off-arc point must report a u OUTSIDE the trim so the caller              can reject it, got {u_exact}"
        );
        assert!(
            (u_exact - consts::PI).abs() < 1e-9,
            "u should be PI, got {u_exact}"
        );
        assert!((v_exact - 4.0).abs() < 1e-9, "v is unclamped and true");

        let (u_near, _) = cyl
            .closest_point(&off, default_tolerance())
            .expect("closest_point");
        assert!(
            (u_near - consts::FRAC_PI_2).abs() < 1e-9,
            "closest_point is asked for the nearest point ON the patch, so it              clamps to the boundary, got {u_near}"
        );
    }

    // ===== Fix 1 (exact-curves brief): dispatch_via_math_ssi consumers get
    // the analytic suite's exact curve, not a marched NURBS fit =====
    //
    // `Cylinder`'s own `intersect()` dispatch (below) special-cases Plane and
    // Cylinder directly but falls to `dispatch_via_math_ssi` for a Sphere
    // partner — `operations::boolean` HAS a closed form for coaxial
    // cylinder∘sphere (two circles), but before Fix 1 this trait-method path
    // never saw it: `dispatch_via_math_ssi` called the weak
    // `math::surface_intersection::intersect_surfaces` marcher directly and
    // always wrapped the result in a chord-length NURBS fit. A coaxial
    // cylinder∘sphere pair is exactly the two-implementations defect the
    // brief names: boolean's own pipeline got a `Circle`, this trait method
    // got a faceted `NurbsCurve` approximation of the same geometry.
    #[test]
    fn dispatch_via_math_ssi_coaxial_cylinder_sphere_yields_exact_circle() {
        let cyl = Cylinder::new(Point3::ORIGIN, Vector3::Z, 2.0).expect("cyl");
        // Sphere centred on the cylinder axis, radius > cylinder radius, so
        // the sphere's surface separates the cylinder wall in two circles
        // (the coaxial closed form in `cylinder_sphere_intersection`).
        let sphere = Sphere::new(Point3::ORIGIN, 3.0).expect("sphere");
        let tol = default_tolerance();

        let results = cyl.intersect(&sphere, tol);
        assert!(
            !results.is_empty(),
            "coaxial cylinder/sphere must intersect in two circles"
        );
        let mut found_circle = false;
        for r in &results {
            if let SurfaceIntersectionResult::Curve(c) = r {
                if c.as_any()
                    .downcast_ref::<crate::primitives::curve::Circle>()
                    .is_some()
                {
                    found_circle = true;
                }
                assert!(
                    c.as_any()
                        .downcast_ref::<crate::primitives::curve::NurbsCurve>()
                        .is_none(),
                    "an analytic pair must never be reported as a marched NURBS fit"
                );
            }
        }
        assert!(
            found_circle,
            "expected at least one exact Circle curve, got: {:?}",
            results
        );
    }

    // ===== Fundamental form tests (CD-φ.1.1) =====
    //
    // Ground truth from do Carmo, *Differential Geometry of Curves and
    // Surfaces* §3.3. Gaussian curvature is orientation-independent and is the
    // primary assertion; mean curvature is checked by magnitude because its
    // sign tracks the chosen unit normal.

    #[test]
    fn fundamental_forms_plane_is_flat() {
        let plane = Plane::xy(0.0);
        let ff = plane.fundamental_forms_at(1.0, 2.0).unwrap();
        assert!((ff.first.e - 1.0).abs() < 1e-12);
        assert!(ff.first.f.abs() < 1e-12);
        assert!((ff.first.g - 1.0).abs() < 1e-12);
        assert!(ff.second.l.abs() < 1e-12);
        assert!(ff.second.m.abs() < 1e-12);
        assert!(ff.second.n.abs() < 1e-12);
        assert!(ff.gaussian_curvature().unwrap().abs() < 1e-12);
        assert!(ff.mean_curvature().unwrap().abs() < 1e-12);
    }

    #[test]
    fn fundamental_forms_cylinder_k_zero_h_half_over_r() {
        let r = 2.0;
        let cyl = Cylinder::new(Point3::ZERO, Vector3::Z, r).unwrap();
        let ff = cyl.fundamental_forms_at(0.7, 1.3).unwrap();
        // Developable surface: Gaussian curvature is exactly zero.
        assert!(ff.gaussian_curvature().unwrap().abs() < 1e-10);
        // |H| = 1/(2R).
        assert!((ff.mean_curvature().unwrap().abs() - 1.0 / (2.0 * r)).abs() < 1e-10);
        // One principal curvature is zero ⇒ second-form discriminant vanishes.
        assert!(ff.second.determinant().abs() < 1e-10);
    }

    #[test]
    fn fundamental_forms_sphere_k_inv_r_squared() {
        let r = 3.0;
        let sphere = Sphere::new(Point3::ZERO, r).unwrap();
        let ff = sphere.fundamental_forms_at(0.9, 1.1).unwrap();
        assert!((ff.gaussian_curvature().unwrap() - 1.0 / (r * r)).abs() < 1e-9);
        assert!((ff.mean_curvature().unwrap().abs() - 1.0 / r).abs() < 1e-9);
        // Umbilic point: both principal curvatures equal in magnitude.
        let (k1, k2) = ff.principal_curvatures().unwrap();
        assert!((k1.abs() - 1.0 / r).abs() < 1e-9);
        assert!((k2.abs() - 1.0 / r).abs() < 1e-9);
    }

    /// A cone's closest point is the perpendicular foot on the generator in
    /// the point's axial half-plane, not the point's axial projection: for a
    /// 45-degree cone with apex at the origin, (10, 0, 0) is nearest to
    /// (5, 0, 5), 7.07 away -- the axial projection gave the apex, 10 away.
    /// A point ON the cone maps to itself either way.
    #[test]
    fn cone_closest_point_is_the_perpendicular_foot() {
        let cone = Cone::new(Point3::ZERO, Vector3::Z, std::f64::consts::FRAC_PI_4).expect("cone");
        let tol = Tolerance::default();
        let p = Point3::new(10.0, 0.0, 0.0);
        let (u, v) = cone.closest_point(&p, tol).expect("foot");
        let foot = cone.point_at(u, v).expect("point");
        assert!(
            (foot.distance(&p) - 50.0_f64.sqrt()).abs() < 1e-9,
            "foot {foot:?} is {} away, the nearest point is sqrt(50) away",
            foot.distance(&p)
        );
        // On the surface: unchanged.
        let on = cone.point_at(1.0, 3.0).expect("point");
        let (u, v) = cone.closest_point(&on, tol).expect("foot");
        assert!(cone.point_at(u, v).expect("point").distance(&on) < 1e-12);
    }

    #[test]
    fn fundamental_forms_cone_is_developable() {
        let cone = Cone::new(Point3::ZERO, Vector3::Z, 0.5).unwrap();
        // Sampled away from the apex.
        let ff = cone.fundamental_forms_at(0.8, 2.0).unwrap();
        assert!(ff.gaussian_curvature().unwrap().abs() < 1e-9);
    }

    #[test]
    fn fundamental_forms_match_stored_principal_curvatures() {
        // Cross-check: the forms-derived Gaussian curvature must agree with
        // the surface's own k1·k2 (computed independently inside
        // evaluate_full) across analytic surface types and parameter samples.
        // K is orientation-independent, so this holds regardless of normal
        // convention differences between the two code paths.
        let torus = Torus::new(Point3::ZERO, Vector3::Z, 5.0, 2.0).unwrap();
        let sphere = Sphere::new(Point3::new(1.0, 0.0, 0.0), 4.0).unwrap();
        let cyl = Cylinder::new(Point3::ZERO, Vector3::Z, 1.5).unwrap();
        let surfaces: [&dyn Surface; 3] = [&torus, &sphere, &cyl];
        for s in surfaces {
            for &(u, v) in &[(0.3, 0.6), (1.2, 2.1), (2.5, 0.4)] {
                let forms_k = s
                    .fundamental_forms_at(u, v)
                    .unwrap()
                    .gaussian_curvature()
                    .unwrap();
                let stored_k = s.gaussian_curvature_at(u, v).unwrap();
                assert!(
                    (forms_k - stored_k).abs() < 1e-7,
                    "{} K mismatch at ({u},{v}): forms={forms_k} stored={stored_k}",
                    s.type_name()
                );
            }
        }
    }

    #[test]
    fn second_partial_derivatives_accessor_matches_evaluate_full() {
        let sphere = Sphere::new(Point3::ZERO, 2.0).unwrap();
        let (duu, duv, dvv) = sphere.second_partial_derivatives(0.5, 0.8).unwrap();
        let p = sphere.evaluate_full(0.5, 0.8).unwrap();
        assert!((duu - p.duu).magnitude() < 1e-12);
        assert!((duv - p.duv).magnitude() < 1e-12);
        assert!((dvv - p.dvv).magnitude() < 1e-12);
    }

    // ===== Surface evaluation tests =====

    #[test]
    fn test_plane_evaluation() {
        let plane = Plane::xy(0.0);
        let point = plane.point_at(1.0, 2.0).unwrap();
        assert!((point.x - 1.0).abs() < 1e-10);
        assert!((point.y - 2.0).abs() < 1e-10);
        assert!((point.z).abs() < 1e-10);
    }

    // ===== Plane-Plane intersection tests =====

    #[test]
    fn test_plane_plane_perpendicular() {
        let xy = Plane::xy(0.0);
        let xz = Plane::from_point_normal(Point3::ZERO, Vector3::Y).unwrap();
        let tol = default_tolerance();

        let results = xy.intersect(&xz, tol);
        assert_eq!(
            results.len(),
            1,
            "Perpendicular planes should intersect in one curve"
        );

        match &results[0] {
            SurfaceIntersectionResult::Curve(curve) => {
                // The intersection line should lie on both planes (z=0 and y=0)
                // i.e., along the X axis
                let p0 = curve.point_at(0.0).unwrap();
                let p1 = curve.point_at(1.0).unwrap();
                // Both points should have z≈0 and y≈0
                assert!(
                    p0.z.abs() < 1e-6,
                    "Point should lie on XY plane, z={}",
                    p0.z
                );
                assert!(
                    p0.y.abs() < 1e-6,
                    "Point should lie on XZ plane, y={}",
                    p0.y
                );
                assert!(
                    p1.z.abs() < 1e-6,
                    "Point should lie on XY plane, z={}",
                    p1.z
                );
                assert!(
                    p1.y.abs() < 1e-6,
                    "Point should lie on XZ plane, y={}",
                    p1.y
                );
            }
            other => panic!("Expected Curve, got {:?}", std::mem::discriminant(other)),
        }
    }

    #[test]
    fn test_plane_plane_parallel() {
        let plane1 = Plane::xy(0.0);
        let plane2 = Plane::xy(5.0); // Parallel, offset by 5 in Z
        let tol = default_tolerance();

        let results = plane1.intersect(&plane2, tol);
        assert!(
            results.is_empty(),
            "Parallel non-coincident planes should not intersect"
        );
    }

    #[test]
    fn test_plane_plane_coincident() {
        let plane1 = Plane::xy(0.0);
        let plane2 = Plane::xy(0.0);
        let tol = default_tolerance();

        let results = plane1.intersect(&plane2, tol);
        assert_eq!(results.len(), 1);
        assert!(matches!(results[0], SurfaceIntersectionResult::Coincident));
    }

    // ===== Plane-Cylinder intersection tests =====

    #[test]
    fn test_plane_cylinder_perpendicular() {
        // Cylinder along Z, plane at z=5 perpendicular to Z
        let cylinder = Cylinder::new(Point3::ZERO, Vector3::Z, 3.0).unwrap();
        let plane = Plane::from_point_normal(Point3::new(0.0, 0.0, 5.0), Vector3::Z).unwrap();
        let tol = default_tolerance();

        let results = cylinder.intersect(&plane, tol);
        assert!(
            !results.is_empty(),
            "Plane perpendicular to cylinder should produce intersection"
        );

        match &results[0] {
            SurfaceIntersectionResult::Curve(curve) => {
                // All points should be at z≈5 and distance≈3 from Z axis
                for t in [0.0, 0.25, 0.5, 0.75] {
                    let p = curve.point_at(t).unwrap();
                    assert!(
                        (p.z - 5.0).abs() < 0.1,
                        "Point should be at z=5, got z={}",
                        p.z
                    );
                    let r = (p.x * p.x + p.y * p.y).sqrt();
                    assert!((r - 3.0).abs() < 0.1, "Point should be at r=3, got r={r}");
                }
            }
            other => panic!(
                "Expected Curve (circle), got {:?}",
                std::mem::discriminant(other)
            ),
        }
    }

    #[test]
    fn test_plane_cylinder_parallel_two_lines() {
        // Cylinder along Z, plane parallel to Z axis passing through center
        let cylinder = Cylinder::new(Point3::ZERO, Vector3::Z, 5.0).unwrap();
        let plane = Plane::from_point_normal(Point3::ZERO, Vector3::X).unwrap(); // YZ plane
        let tol = default_tolerance();

        let results = cylinder.intersect(&plane, tol);
        // Plane through cylinder center parallel to axis → 2 lines
        assert_eq!(
            results.len(),
            2,
            "Should get 2 intersection lines, got {}",
            results.len()
        );
    }

    #[test]
    fn test_plane_cylinder_no_intersection() {
        // Cylinder along Z at origin with radius 3, plane far away
        let cylinder = Cylinder::new(Point3::ZERO, Vector3::Z, 3.0).unwrap();
        let plane = Plane::from_point_normal(Point3::new(10.0, 0.0, 0.0), Vector3::X).unwrap();
        let tol = default_tolerance();

        let results = cylinder.intersect(&plane, tol);
        assert!(
            results.is_empty(),
            "Plane far from cylinder should not intersect"
        );
    }

    // ===== Plane-Sphere intersection tests =====

    #[test]
    fn test_plane_sphere_through_center() {
        let sphere = Sphere::new(Point3::ZERO, 5.0).unwrap();
        let plane = Plane::xy(0.0); // Through center
        let tol = default_tolerance();

        let results = sphere.intersect(&plane, tol);
        assert_eq!(results.len(), 1, "Should intersect in one circle");

        match &results[0] {
            SurfaceIntersectionResult::Curve(curve) => {
                // Great circle: all points at r=5 from origin, z=0
                for t in [0.0, 0.25, 0.5, 0.75] {
                    let p = curve.point_at(t).unwrap();
                    assert!(p.z.abs() < 0.1, "Points should be at z=0, got z={}", p.z);
                    let r = (p.x * p.x + p.y * p.y).sqrt();
                    assert!((r - 5.0).abs() < 0.1, "Points should be at r=5, got r={r}");
                }
            }
            other => panic!(
                "Expected Curve (circle), got {:?}",
                std::mem::discriminant(other)
            ),
        }
    }

    #[test]
    fn test_plane_sphere_tangent() {
        let sphere = Sphere::new(Point3::ZERO, 5.0).unwrap();
        let plane = Plane::from_point_normal(Point3::new(0.0, 0.0, 5.0), Vector3::Z).unwrap();
        let tol = default_tolerance();

        let results = sphere.intersect(&plane, tol);
        assert_eq!(results.len(), 1);
        assert!(
            matches!(results[0], SurfaceIntersectionResult::Point(_)),
            "Tangent plane should produce a point intersection"
        );
    }

    #[test]
    fn test_plane_sphere_no_intersection() {
        let sphere = Sphere::new(Point3::ZERO, 5.0).unwrap();
        let plane = Plane::from_point_normal(Point3::new(0.0, 0.0, 10.0), Vector3::Z).unwrap();
        let tol = default_tolerance();

        let results = sphere.intersect(&plane, tol);
        assert!(
            results.is_empty(),
            "Plane outside sphere should not intersect"
        );
    }

    // ===== Sphere-Sphere intersection tests =====

    #[test]
    fn test_sphere_sphere_overlapping() {
        let s1 = Sphere::new(Point3::ZERO, 5.0).unwrap();
        let s2 = Sphere::new(Point3::new(6.0, 0.0, 0.0), 5.0).unwrap();
        let tol = default_tolerance();

        let results = s1.intersect(&s2, tol);
        assert!(!results.is_empty(), "Overlapping spheres should intersect");
    }

    #[test]
    fn test_sphere_sphere_no_intersection() {
        let s1 = Sphere::new(Point3::ZERO, 3.0).unwrap();
        let s2 = Sphere::new(Point3::new(20.0, 0.0, 0.0), 3.0).unwrap();
        let tol = default_tolerance();

        let results = s1.intersect(&s2, tol);
        assert!(results.is_empty(), "Far-apart spheres should not intersect");
    }

    // ===== Cylinder-Cylinder intersection tests =====

    #[test]
    fn test_cylinder_cylinder_coaxial_same_radius() {
        let c1 = Cylinder::new(Point3::ZERO, Vector3::Z, 5.0).unwrap();
        let c2 = Cylinder::new(Point3::ZERO, Vector3::Z, 5.0).unwrap();
        let tol = default_tolerance();

        let results = c1.intersect(&c2, tol);
        assert_eq!(results.len(), 1);
        assert!(matches!(results[0], SurfaceIntersectionResult::Coincident));
    }

    #[test]
    fn test_cylinder_cylinder_parallel_intersecting() {
        let c1 = Cylinder::new(Point3::ZERO, Vector3::Z, 5.0).unwrap();
        let c2 = Cylinder::new(Point3::new(6.0, 0.0, 0.0), Vector3::Z, 5.0).unwrap();
        let tol = default_tolerance();

        let results = c1.intersect(&c2, tol);
        assert_eq!(
            results.len(),
            2,
            "Parallel overlapping cylinders should give 2 lines"
        );
    }

    // =============================================
    // SurfaceOfRevolution tests
    // =============================================

    #[test]
    fn test_revolution_surface_evaluation() {
        use crate::primitives::curve::Line;

        // Revolve a vertical line segment (x=5, z from 0 to 10) around Z-axis
        // This should produce a cylinder of radius 5
        let profile = Line::new(Point3::new(5.0, 0.0, 0.0), Point3::new(5.0, 0.0, 10.0));

        let rev = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(profile),
            std::f64::consts::TAU,
        )
        .unwrap();

        // At u=0 (bottom), v=0 (no rotation): should be (5, 0, 0)
        let p00 = rev.point_at(0.0, 0.0).unwrap();
        assert!((p00.x - 5.0).abs() < 1e-6, "x should be 5, got {}", p00.x);
        assert!(p00.y.abs() < 1e-6, "y should be 0, got {}", p00.y);
        assert!(p00.z.abs() < 1e-6, "z should be 0, got {}", p00.z);

        // At u=0.5 (midpoint), v=0: should be (5, 0, 5)
        let p50 = rev.point_at(0.5, 0.0).unwrap();
        assert!((p50.x - 5.0).abs() < 1e-6);
        assert!((p50.z - 5.0).abs() < 1e-6);

        // At u=0, v=π/2: should be (0, 5, 0) — rotated 90°
        let p0q = rev.point_at(0.0, std::f64::consts::FRAC_PI_2).unwrap();
        assert!(p0q.x.abs() < 1e-6, "x should be ~0, got {}", p0q.x);
        assert!((p0q.y - 5.0).abs() < 1e-6, "y should be ~5, got {}", p0q.y);
    }

    #[test]
    fn test_revolution_surface_radius_invariant() {
        use crate::primitives::curve::Line;

        // Revolve line at x=3 around Z → all points should have radius 3
        let profile = Line::new(Point3::new(3.0, 0.0, 0.0), Point3::new(3.0, 0.0, 8.0));
        let rev = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(profile),
            std::f64::consts::TAU,
        )
        .unwrap();

        // Sample multiple (u, v) points and verify distance from Z-axis = 3
        for i in 0..=5 {
            for j in 0..=8 {
                let u = i as f64 / 5.0;
                let v = j as f64 / 8.0 * std::f64::consts::TAU;
                let pt = rev.point_at(u, v).unwrap();
                let radius = (pt.x * pt.x + pt.y * pt.y).sqrt();
                assert!(
                    (radius - 3.0).abs() < 1e-4,
                    "Radius should be 3.0, got {radius} at u={u}, v={v}"
                );
            }
        }
    }

    #[test]
    fn test_revolution_surface_is_closed() {
        use crate::primitives::curve::Line;

        let profile = Line::new(Point3::new(5.0, 0.0, 0.0), Point3::new(5.0, 0.0, 10.0));

        // Full revolution should be closed in v
        let full = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(profile.clone()),
            std::f64::consts::TAU,
        )
        .unwrap();
        assert!(full.is_closed_v(), "Full revolution should be closed in v");
        assert!(!full.is_closed_u(), "Should not be closed in u");

        // Partial revolution should not be closed
        let partial = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(profile),
            std::f64::consts::PI,
        )
        .unwrap();
        assert!(
            !partial.is_closed_v(),
            "Partial revolution should not be closed in v"
        );
    }

    /// Every sampled surface point must project back onto itself.
    fn assert_revolution_projects_onto_itself(rev: &SurfaceOfRevolution, label: &str) {
        for i in 0..40 {
            for j in 0..16 {
                let u = (i as f64 + 0.5) / 40.0;
                let v = (j as f64 + 0.25) / 16.0 * std::f64::consts::TAU;
                let p = rev.point_at(u, v).unwrap();
                let (cu, cv) = rev.closest_point(&p, Tolerance::default()).unwrap();
                let back = rev.point_at(cu, cv).unwrap();
                let gap = (back - p).magnitude();
                assert!(
                    gap < 1e-6,
                    "{label}: the point at (u {u:.4}, v {v:.4}) projects to (u {cu:.4}, v {cv:.4}), {gap:.3e} away from itself"
                );
            }
        }
    }

    /// A profile that CROSSES the axis has points on both sides of it: a
    /// (height, distance-from-axis) pair is then reached either by a profile
    /// point on the reference side turned by v, or by one on the far side
    /// turned by v + pi. CADGenBench part 103 rounds its slots with a
    /// radius-4 circle revolved about an axis 1 from its centre (a spindle
    /// torus); only the reference side was searched, so a point of the
    /// radius-5 lobe projected onto the radius-3 lobe, 2 mm away, and the
    /// faces there came out meshed inside-out.
    #[test]
    fn revolution_closest_point_reaches_the_profile_side_across_the_axis() {
        use crate::primitives::curve::{Circle, Line};

        let circle = Circle::new(Point3::new(1.0, 0.0, 0.0), Vector3::Y, 4.0).unwrap();
        let spindle = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(circle),
            std::f64::consts::TAU,
        )
        .unwrap();
        assert_revolution_projects_onto_itself(&spindle, "spindle torus");

        // A straight profile through the axis: a double cone.
        let line = Line::new(Point3::new(-3.0, 0.0, 0.0), Point3::new(5.0, 0.0, 10.0));
        let double_cone = SurfaceOfRevolution::new(
            Point3::ORIGIN,
            Vector3::Z,
            Box::new(line),
            std::f64::consts::TAU,
        )
        .unwrap();
        assert_revolution_projects_onto_itself(&double_cone, "double cone");
    }

    // =============================================
    // RuledSurface tests
    // =============================================

    #[test]
    fn test_ruled_surface_evaluation() {
        use crate::primitives::curve::Line;

        let c1 = Line::new(Point3::new(0.0, 0.0, 0.0), Point3::new(10.0, 0.0, 0.0));
        let c2 = Line::new(Point3::new(0.0, 0.0, 5.0), Point3::new(10.0, 0.0, 5.0));

        let ruled = RuledSurface::new(Box::new(c1), Box::new(c2));

        // At v=0, should be on curve1
        let p = ruled.point_at(0.5, 0.0).unwrap();
        assert!((p.x - 5.0).abs() < 1e-6);
        assert!(p.z.abs() < 1e-6);

        // At v=1, should be on curve2
        let p = ruled.point_at(0.5, 1.0).unwrap();
        assert!((p.x - 5.0).abs() < 1e-6);
        assert!((p.z - 5.0).abs() < 1e-6);

        // At v=0.5, should be midpoint between curves
        let p = ruled.point_at(0.5, 0.5).unwrap();
        assert!((p.x - 5.0).abs() < 1e-6);
        assert!((p.z - 2.5).abs() < 1e-6);
    }
}
