//! Analytical curve representations for B-Rep edges.
//!
//! Supported curve kinds:
//! - Lines, arcs, ellipses, parabolas, hyperbolas
//! - NURBS curves (rational)
//! - Composite curves and curve-on-surface
//!
//! Capabilities: evaluation, derivatives, intersection, projection.
//!
//! References:
//! - ISO 10303-42:2022 Geometric and topological representation
//! - Piegl & Tiller, "The NURBS Book", 2nd Ed.
//! - Stroud, "Boundary Representation Modelling Techniques"
//!
//! Indexed access into control-point arrays, knot vectors, and Bézier
//! coefficient buffers is the canonical idiom for curve evaluation — all
//! `arr[i]` sites are bounds-guaranteed by curve degree and knot-span
//! ranges. Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::{conic, spline_fit};
use crate::math::{consts, MathError, MathResult, Matrix4, Point3, Tolerance, Vector3};
use std::fmt;

/// Curve ID type for efficient referencing
pub type CurveId = u32;

/// Curve continuity classification
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Continuity {
    /// Position continuous (G0)
    G0,
    /// Tangent continuous (G1)
    G1,
    /// Curvature continuous (G2)
    G2,
    /// Torsion continuous (G3)
    G3,
    /// Unknown or undefined continuity
    Unknown,
}

/// Parametric range for curve evaluation
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParameterRange {
    pub start: f64,
    pub end: f64,
}

impl ParameterRange {
    /// Create new parameter range
    pub fn new(start: f64, end: f64) -> Self {
        debug_assert!(start <= end, "Invalid parameter range");
        Self { start, end }
    }

    /// Standard [0, 1] range
    pub fn unit() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
        }
    }

    /// Check if parameter is in range
    #[inline]
    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && t <= self.end
    }

    /// Clamp parameter to range
    #[inline]
    pub fn clamp(&self, t: f64) -> f64 {
        t.clamp(self.start, self.end)
    }

    /// Get parameter span
    #[inline]
    pub fn span(&self) -> f64 {
        self.end - self.start
    }

    /// Normalize parameter to [0, 1]
    #[inline]
    pub fn normalize(&self, t: f64) -> f64 {
        (t - self.start) / self.span()
    }

    /// Denormalize from [0, 1] to actual range
    #[inline]
    pub fn denormalize(&self, u: f64) -> f64 {
        self.start + u * self.span()
    }
}

/// Result of curve evaluation with full differential geometry
#[derive(Debug, Clone, Copy)]
pub struct CurvePoint {
    /// Position at parameter
    pub position: Point3,
    /// First derivative (tangent vector)
    pub derivative1: Vector3,
    /// Second derivative (acceleration vector)
    pub derivative2: Option<Vector3>,
    /// Third derivative (jerk vector)
    pub derivative3: Option<Vector3>,
}

impl CurvePoint {
    /// Get unit tangent vector
    pub fn tangent(&self) -> MathResult<Vector3> {
        self.derivative1.normalize()
    }

    /// Get curvature vector
    pub fn curvature_vector(&self) -> Option<Vector3> {
        self.derivative2
    }

    /// Get curvature magnitude (1/radius)
    pub fn curvature(&self) -> Option<f64> {
        match self.derivative2 {
            Some(d2) => {
                let d1_mag = self.derivative1.magnitude();
                if d1_mag < consts::EPSILON {
                    return None;
                }
                let cross = self.derivative1.cross(&d2);
                Some(cross.magnitude() / d1_mag.powi(3))
            }
            None => None,
        }
    }

    /// Get radius of curvature
    pub fn radius_of_curvature(&self) -> Option<f64> {
        self.curvature().map(|k| {
            if k < consts::EPSILON {
                f64::INFINITY
            } else {
                1.0 / k
            }
        })
    }

    /// Get binormal vector (tangent × normal)
    pub fn binormal(&self) -> Option<Vector3> {
        match (self.tangent().ok(), self.principal_normal()) {
            (Some(t), Some(n)) => Some(t.cross(&n)),
            _ => None,
        }
    }

    /// Get principal normal vector
    pub fn principal_normal(&self) -> Option<Vector3> {
        match self.derivative2 {
            Some(d2) => match self.tangent().ok() {
                Some(t) => {
                    let proj = d2 - t * d2.dot(&t);
                    proj.normalize().ok()
                }
                None => None,
            },
            None => None,
        }
    }

    /// Get torsion (rate of change of binormal)
    pub fn torsion(&self) -> Option<f64> {
        match (self.derivative2, self.derivative3) {
            (Some(d2), Some(d3)) => {
                let cross = self.derivative1.cross(&d2);
                let cross_mag_sq = cross.magnitude_squared();
                if cross_mag_sq < consts::EPSILON * consts::EPSILON {
                    return None;
                }
                Some(cross.dot(&d3) / cross_mag_sq)
            }
            _ => None,
        }
    }
}

/// Common trait for all curve types.
pub trait Curve: fmt::Debug + Send + Sync {
    /// Get self as Any for downcasting
    fn as_any(&self) -> &dyn std::any::Any;

    /// Evaluate curve at parameter t with specified derivative order
    fn evaluate(&self, t: f64) -> MathResult<CurvePoint>;

    /// Evaluate up to nth derivative (0 = position only)
    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>>;

    /// Get point on curve (position only)
    fn point_at(&self, t: f64) -> MathResult<Point3> {
        Ok(self.evaluate(t)?.position)
    }

    /// The point `share` of the way along the parameter range, from 0 at its
    /// start to 1 at its end, whatever the range is.
    fn point_at_share(&self, share: f64) -> MathResult<Point3> {
        let r = self.parameter_range();
        self.point_at(r.start + (r.end - r.start) * share)
    }

    /// Get tangent at parameter
    fn tangent_at(&self, t: f64) -> MathResult<Vector3> {
        let eval = self.evaluate(t)?;
        eval.derivative1.normalize()
    }

    /// Get curvature at parameter
    fn curvature_at(&self, t: f64) -> MathResult<f64> {
        let eval = self.evaluate(t)?;
        eval.curvature().ok_or(MathError::NumericalInstability)
    }

    /// Get parameter range
    fn parameter_range(&self) -> ParameterRange;

    /// Is curve closed?
    fn is_closed(&self) -> bool;

    /// Is curve periodic? (closed with C∞ continuity)
    fn is_periodic(&self) -> bool {
        false
    }

    /// Get period if periodic
    fn period(&self) -> Option<f64> {
        None
    }

    /// Is curve linear (within tolerance)?
    fn is_linear(&self, tolerance: Tolerance) -> bool;

    /// Is curve planar (within tolerance)?
    fn is_planar(&self, tolerance: Tolerance) -> bool;

    /// Get plane if curve is planar  
    fn get_plane(&self, tolerance: Tolerance) -> Option<crate::primitives::surface::Plane>;

    /// Reverse curve direction
    fn reversed(&self) -> Box<dyn Curve>;

    /// Transform curve by matrix
    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve>;

    /// Get arc length between parameters
    fn arc_length_between(&self, t1: f64, t2: f64, tolerance: Tolerance) -> MathResult<f64>;

    /// Get total arc length
    fn arc_length(&self, tolerance: Tolerance) -> f64 {
        let range = self.parameter_range();
        self.arc_length_between(range.start, range.end, tolerance)
            .unwrap_or(0.0)
    }

    /// Parameter at arc length from start
    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64>;

    /// Find closest point on curve to given point
    fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, Point3)>;

    /// Find all parameters where curve passes through point
    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64>;

    /// Split curve at parameter
    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)>;

    /// Extract subcurve between parameters
    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>>;

    /// Check continuity with another curve at connection point
    fn check_continuity(&self, other: &dyn Curve, at_end: bool, tolerance: Tolerance)
        -> Continuity;

    /// Convert to NURBS representation
    fn to_nurbs(&self) -> NurbsCurve;

    /// Get curve type name
    fn type_name(&self) -> &'static str;

    /// Parameters strictly inside the curve's range where its evaluation is
    /// pieced together (a spline's knots, the switch between two forms of
    /// one curve): a derivative there, or by rounding the position, may
    /// jump, so an adaptive rule along the curve integrates between them
    /// (a rule bisecting across a jump never converges). Ascending; none
    /// where one smooth form holds throughout.
    fn breakpoints(&self) -> Vec<f64> {
        Vec::new()
    }

    /// The relative accuracy of [`Curve::evaluate`] at `t`: how far, as a
    /// fraction of their own size, the position and derivatives it returns
    /// may lie from the curve's, by rounding. `ε` where every value is a
    /// short closed form of the parameter; more where the evaluation
    /// subtracts nearly equal lengths (a swept intersection beside a turn).
    /// An adaptive rule cannot resolve an integrand past it, however finely
    /// it bisects.
    fn evaluation_accuracy(&self, _t: f64) -> f64 {
        f64::EPSILON
    }

    /// Get bounding box
    fn bounding_box(&self) -> (Point3, Point3);

    /// Intersect with another curve
    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>>;

    /// Intersect with plane
    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>>;

    /// Project point onto curve (may have multiple solutions)
    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)>;

    /// The curve moved `distance` to its left in the plane with `normal`,
    /// along `normal × direction`, keeping its parameters. Exact for lines and
    /// arcs; for others a spline within the default tolerance. An error where
    /// the offset folds or comes apart at a corner.
    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        let curve = self.clone_box();
        Ok(Box::new(super::offsets::sideways(
            curve.as_ref(),
            distance,
            normal,
            Tolerance::default(),
        )?))
    }

    /// Clone as trait object
    fn clone_box(&self) -> Box<dyn Curve>;
}

/// Result of curve-curve intersection
#[derive(Debug, Clone)]
pub struct CurveIntersection {
    /// Parameter on first curve
    pub t1: f64,
    /// Parameter on second curve
    pub t2: f64,
    /// Intersection point
    pub point: Point3,
    /// Type of intersection
    pub intersection_type: IntersectionType,
}

/// Type of curve intersection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntersectionType {
    /// Curves cross transversely
    Transverse,
    /// Curves are tangent
    Tangent,
    /// Curves overlap
    Overlap,
}

/// Line segment between two points
#[derive(Debug, Clone)]
pub struct Line {
    pub start: Point3,
    pub end: Point3,
    pub range: ParameterRange,
}

impl Line {
    /// Create line from two points
    /// Create line from two points - OPTIMIZED FOR SPEED
    #[inline(always)]
    pub fn new(start: Point3, end: Point3) -> Self {
        Self {
            start,
            end,
            range: ParameterRange::unit(),
        }
    }

    /// Get direction vector (not normalized)
    #[inline]
    pub fn direction(&self) -> Vector3 {
        self.end - self.start
    }

    /// Get length
    #[inline]
    pub fn length(&self) -> f64 {
        self.direction().magnitude()
    }
}

impl Curve for Line {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let t = self.range.clamp(t);
        let dir = self.direction();

        Ok(CurvePoint {
            position: self.start + dir * t,
            derivative1: dir,
            derivative2: Some(Vector3::ZERO),
            derivative3: Some(Vector3::ZERO),
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let t = self.range.clamp(t);
        let mut result = vec![self.start + self.direction() * t];

        if order >= 1 {
            result.push(self.direction());
        }

        // All higher derivatives are zero for a line
        for _ in 2..=order {
            result.push(Vector3::ZERO);
        }

        Ok(result)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        true
    }

    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        true
    }

    fn get_plane(&self, _tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        // A line defines a pencil of planes; return one perpendicular to the line
        let dir = self.direction().normalize().ok()?;
        let normal = dir.perpendicular();
        crate::primitives::surface::Plane::from_point_normal(self.start, normal).ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(Line {
            start: self.end,
            end: self.start,
            range: self.range,
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        Box::new(Line {
            start: matrix.transform_point(&self.start),
            end: matrix.transform_point(&self.end),
            range: self.range,
        })
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);
        Ok(self.length() * (t2 - t1).abs())
    }

    fn parameter_at_length(&self, length: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let total_length = self.length();
        if total_length < consts::EPSILON {
            return Ok(0.0);
        }
        Ok((length / total_length).clamp(0.0, 1.0))
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let dir = self.direction();
        let to_point = *point - self.start;
        let dir_mag_sq = dir.magnitude_squared();

        if dir_mag_sq < consts::EPSILON {
            // Degenerate line
            return Ok((0.0, self.start));
        }

        let t = (to_point.dot(&dir) / dir_mag_sq).clamp(0.0, 1.0);
        let closest = self.start + dir * t;

        Ok((t, closest))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        match self.closest_point(point, tolerance) {
            Ok((t, closest)) => {
                if point.distance(&closest) < tolerance.distance() {
                    vec![t]
                } else {
                    vec![]
                }
            }
            Err(_) => vec![],
        }
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let t = self.range.clamp(t);
        let mid_point = self.point_at(t)?;

        let first = Box::new(Line {
            start: self.start,
            end: mid_point,
            range: ParameterRange::unit(),
        });

        let second = Box::new(Line {
            start: mid_point,
            end: self.end,
            range: ParameterRange::unit(),
        });

        Ok((first, second))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);

        Ok(Box::new(Line {
            start: self.point_at(t1)?,
            end: self.point_at(t2)?,
            range: ParameterRange::new(0.0, 1.0),
        }))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        let (mine, theirs) = (self.parameter_range(), other.parameter_range());
        let (my_t, other_t) = if at_end {
            (mine.end, theirs.start)
        } else {
            (mine.start, theirs.end)
        };

        let my_point = match self.evaluate(my_t) {
            Ok(p) => p,
            Err(_) => return Continuity::Unknown,
        };
        let other_point = match other.evaluate(other_t) {
            Ok(p) => p,
            Err(_) => return Continuity::Unknown,
        };

        // Check G0 continuity
        if my_point.position.distance(&other_point.position) > tolerance.distance() {
            return Continuity::G0;
        }

        // Check G1 continuity
        let my_tangent = match my_point.tangent() {
            Ok(t) => t,
            Err(_) => return Continuity::G0,
        };
        let other_tangent = match other_point.tangent() {
            Ok(t) => t,
            Err(_) => return Continuity::G0,
        };

        // Unit-tangent chord distance: |t_a − t_b| = 2·sin(θ/2) where θ is
        // the angle between the unit tangents.
        if (my_tangent - other_tangent).magnitude() > tolerance.chord_threshold() {
            return Continuity::G0;
        }

        // Lines have zero curvature, so G2 continuity depends on the other curve
        if let Some(other_curvature) = other_point.curvature() {
            if other_curvature.abs() > tolerance.distance() {
                return Continuity::G1;
            }
        }

        Continuity::G2
    }

    fn to_nurbs(&self) -> NurbsCurve {
        // Linear NURBS with 2 control points
        NurbsCurve {
            degree: 1,
            control_points: vec![self.start, self.end],
            weights: vec![1.0, 1.0],
            knots: vec![0.0, 0.0, 1.0, 1.0],
            range: self.range,
        }
    }

    fn type_name(&self) -> &'static str {
        "Line"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        let min = Point3::new(
            self.start.x.min(self.end.x),
            self.start.y.min(self.end.y),
            self.start.z.min(self.end.z),
        );
        let max = Point3::new(
            self.start.x.max(self.end.x),
            self.start.y.max(self.end.y),
            self.start.z.max(self.end.z),
        );
        (min, max)
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        match self.closest_point(point, tolerance) {
            Ok(result) => vec![result],
            Err(_) => vec![],
        }
    }

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        let dir = self.direction().normalize()?;
        let offset_dir = normal.cross(&dir).normalize()?;

        Ok(Box::new(Line {
            start: self.start + offset_dir * distance,
            end: self.end + offset_dir * distance,
            range: self.range,
        }))
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

/// Circular arc
#[derive(Debug, Clone)]
pub struct Arc {
    pub center: Point3,
    pub normal: Vector3,
    pub x_axis: Vector3, // Reference direction for angle measurement
    pub radius: f64,
    pub start_angle: f64,
    pub sweep_angle: f64,
    pub range: ParameterRange,
}

impl Arc {
    /// Create arc from center, normal, radius, and angles
    pub fn new(
        center: Point3,
        normal: Vector3,
        radius: f64,
        start_angle: f64,
        sweep_angle: f64,
    ) -> MathResult<Self> {
        let normal = normal.normalize()?;

        // Canonical x_axis for cardinal-axis normals so that an arc with
        // normal = +Z and start_angle = 0 begins at world +X — standard
        // CAD convention (DXF/STEP/OpenCascade). The generic
        // `perpendicular()` returns a cross product whose sign depends on
        // the seed axis, which is mathematically valid but surprising.
        // Right-handed cyclic mapping: ±Z→+X, ±X→+Y, ±Y→+Z.
        let x_axis = Self::canonical_x_axis(normal);

        Ok(Self {
            center,
            normal,
            x_axis,
            radius,
            start_angle,
            sweep_angle,
            range: ParameterRange::unit(),
        })
    }

    /// Create full circle
    pub fn circle(center: Point3, normal: Vector3, radius: f64) -> MathResult<Self> {
        Self::new(center, normal, radius, 0.0, consts::TWO_PI)
    }

    /// Create an arc with an EXPLICIT in-plane reference direction.
    ///
    /// Unlike [`Arc::new`], which derives a canonical `x_axis` from the
    /// normal, this preserves a caller-supplied `x_axis` — required by
    /// rigid transforms, which map the arc's own `t = 0` reference under
    /// the same motion (a circle rotated about its center keeps its
    /// parametrisation, not a re-derived canonical one). The supplied
    /// `x_axis` is re-orthogonalised against the (normalised) `normal` so
    /// the frame stays exactly orthonormal under accumulated float error;
    /// if it is parallel to the normal (degenerate), the canonical
    /// `Arc::new` axis is used instead.
    pub fn with_x_axis(
        center: Point3,
        normal: Vector3,
        x_axis: Vector3,
        radius: f64,
        start_angle: f64,
        sweep_angle: f64,
    ) -> MathResult<Self> {
        let normal = normal.normalize()?;
        // Project x_axis into the plane (remove any normal component) and
        // renormalise. `reject` fails only if `normal` is zero-length,
        // which `normalize` above already ruled out; a parallel x_axis
        // rejects to ~0 and fails to normalise — fall back to canonical.
        let x_axis = x_axis
            .reject(&normal)
            .ok()
            .and_then(|v| v.normalize().ok())
            .unwrap_or_else(|| Self::canonical_x_axis(normal));
        Ok(Self {
            center,
            normal,
            x_axis,
            radius,
            start_angle,
            sweep_angle,
            range: ParameterRange::unit(),
        })
    }

    /// Canonical in-plane reference for a (unit) normal — the convention
    /// `Arc::new` applies (±Z→+X, ±X→+Y, ±Y→+Z; otherwise
    /// `normal.perpendicular()`).
    fn canonical_x_axis(normal: Vector3) -> Vector3 {
        const AXIS_EPS: f64 = 1e-10;
        if (normal - Vector3::Z).magnitude() < AXIS_EPS
            || (normal + Vector3::Z).magnitude() < AXIS_EPS
        {
            Vector3::X
        } else if (normal - Vector3::X).magnitude() < AXIS_EPS
            || (normal + Vector3::X).magnitude() < AXIS_EPS
        {
            Vector3::Y
        } else if (normal - Vector3::Y).magnitude() < AXIS_EPS
            || (normal + Vector3::Y).magnitude() < AXIS_EPS
        {
            Vector3::Z
        } else {
            normal
                .perpendicular()
                .normalize()
                .unwrap_or(Vector3::new(1.0, 0.0, 0.0))
        }
    }

    /// The same arc walked the other way. Seen from the other side every angle
    /// changes its sign, so the arc that ended at `start + sweep` starts at
    /// minus that and sweeps as far as before.
    fn turned_round(&self) -> Arc {
        Arc {
            center: self.center,
            normal: -self.normal,
            x_axis: self.x_axis,
            radius: self.radius,
            start_angle: -(self.start_angle + self.sweep_angle),
            sweep_angle: self.sweep_angle,
            range: self.range,
        }
    }

    /// Apply a transform and return the analytic-arc image, or `None` when
    /// the motion is not a similarity (rigid + uniform scale) and the image
    /// is therefore a genuine ellipse (callers fall back to NURBS).
    ///
    /// A circle/arc maps to a circle/arc under any similarity: the centre
    /// moves with the point transform, the supporting-plane normal and the
    /// in-plane `t = 0` reference move with the vector transform (preserving
    /// the parametrisation — a rotated rim's `t = 0` rotates with it), and
    /// the radius scales by the uniform factor. We detect a similarity by
    /// checking that the normal, the in-plane x-axis, AND the in-plane
    /// perpendicular all scale by the same magnitude.
    pub(crate) fn transformed_arc(&self, matrix: &Matrix4) -> Option<Arc> {
        let new_center = matrix.transform_point(&self.center);
        let new_normal = matrix.transform_vector(&self.normal);
        let new_x_axis = matrix.transform_vector(&self.x_axis);
        // The third frame direction must scale identically for the cross-
        // section to stay circular (otherwise the image is an ellipse).
        let new_y_axis = matrix.transform_vector(&self.y_axis());

        let scale_normal = new_normal.magnitude();
        let scale_x = new_x_axis.magnitude();
        let scale_y = new_y_axis.magnitude();

        const SCALE_TOLERANCE: f64 = 1e-10;
        if (scale_x - scale_normal).abs() >= SCALE_TOLERANCE
            || (scale_x - scale_y).abs() >= SCALE_TOLERANCE
        {
            return None;
        }

        let new_normal_unit = new_normal.normalize().ok()?;
        let new_radius = self.radius * scale_x;

        if matrix.determinant() < 0.0 {
            // The in-plane frame is (x_axis, normal × x_axis), right-handed
            // by construction. An orientation-reversing matrix maps
            // normal × x_axis to the NEGATIVE of (L·normal) × (L·x_axis), so
            // an arc rebuilt on (L·normal, L·x_axis) would trace the image
            // with its angle negated, p'(θ) = L·p(−θ): every circle walked
            // the other way round, every partial arc on the wrong side of its
            // own vertices.
            //
            // The normal stays L·normal — the direction every consumer that
            // relates a rim to its cap plane, bore axis or cutting plane
            // compares against (measured: storing −L·normal broke booleans on
            // mirrored parts) — and the reference direction is rotated by the
            // arc's own span c = 2·start + sweep: x'' = cos c·x' − sin c·y',
            // with x' = L·x_axis and y' = L·normal × x'. Then
            // p''(θ) = L·p(c − θ), so the stored `start_angle` and a POSITIVE
            // `sweep_angle` are unchanged and the arc traces the image of the
            // original REVERSED in its parameter, p''(t) = L·p(1 − t). The
            // parameter range is mirrored with it; the transform that owns the
            // edges (`operations::transform`) detects the reversal and flips
            // each edge's orientation and range, so every EDGE still walks
            // from its start vertex to its end vertex.
            let x_prime = new_x_axis.normalize().ok()?;
            let y_prime = new_normal_unit.cross(&x_prime);
            let c = 2.0 * self.start_angle + self.sweep_angle;
            let x_rotated = x_prime * c.cos() - y_prime * c.sin();
            let mut arc = Arc::with_x_axis(
                new_center,
                new_normal_unit,
                x_rotated,
                new_radius,
                self.start_angle,
                self.sweep_angle,
            )
            .ok()?;
            arc.range = ParameterRange::new(1.0 - self.range.end, 1.0 - self.range.start);
            return Some(arc);
        }

        // Preserve the transformed in-plane reference so the arc's
        // parametrisation tracks the rigid motion; `with_x_axis`
        // re-orthogonalises against the new normal and falls back to the
        // canonical axis only if the transformed x-axis degenerates.
        Arc::with_x_axis(
            new_center,
            new_normal_unit,
            new_x_axis,
            new_radius,
            self.start_angle,
            self.sweep_angle,
        )
        .ok()
    }

    /// Get y-axis from x-axis and normal
    #[inline]
    fn y_axis(&self) -> Vector3 {
        self.normal.cross(&self.x_axis)
    }

    /// Get angle at parameter
    #[inline]
    fn angle_at(&self, t: f64) -> f64 {
        self.start_angle + self.sweep_angle * t
    }
}

/// The curve with its parameter from 0 to 1: itself where it runs so already,
/// and else its spline form with the knots brought there.
pub(crate) fn over_unit(curve: Box<dyn Curve>) -> Box<dyn Curve> {
    let r = curve.parameter_range();
    if r.start == 0.0 && r.end == 1.0 {
        return curve;
    }
    let mut spline = curve.to_nurbs();
    let ends = spline.parameter_range();
    let whole = ends.end - ends.start;
    if whole > 0.0 {
        for k in &mut spline.knots {
            *k = (*k - ends.start) / whole;
        }
    }
    spline.range = ParameterRange::unit();
    Box::new(spline)
}

/// The box of `c + u cos t + v sin t` for `t` between `a` and `b`.
fn conic_box(c: Point3, u: Vector3, v: Vector3, a: f64, b: f64) -> (Point3, Point3) {
    let (a, b) = (a.min(b), a.max(b));
    let x = conic::reach(u.x, v.x, a, b);
    let y = conic::reach(u.y, v.y, a, b);
    let z = conic::reach(u.z, v.z, a, b);
    (
        c + Vector3::new(x.0, y.0, z.0),
        c + Vector3::new(x.1, y.1, z.1),
    )
}

/// How smoothly two curves join where they meet: at the end of `a` and the
/// start of `b` if `at_end`, at the start of `a` and the end of `b` if not.
pub(crate) fn continuity(
    a: &dyn Curve,
    b: &dyn Curve,
    at_end: bool,
    tolerance: Tolerance,
) -> Continuity {
    let (mine, theirs) = (a.parameter_range(), b.parameter_range());
    let (my_t, other_t) = if at_end {
        (mine.end, theirs.start)
    } else {
        (mine.start, theirs.end)
    };

    let my_point = match a.evaluate(my_t) {
        Ok(p) => p,
        Err(_) => return Continuity::G0,
    };
    let other_point = match b.evaluate(other_t) {
        Ok(p) => p,
        Err(_) => return Continuity::G0,
    };

    // Check G0
    if my_point.position.distance(&other_point.position) > tolerance.distance() {
        return Continuity::G0;
    }

    // Check G1
    let my_tangent = match my_point.tangent() {
        Ok(t) => t,
        Err(_) => return Continuity::G0,
    };
    let other_tangent = match other_point.tangent() {
        Ok(t) => t,
        Err(_) => return Continuity::G0,
    };

    // Unit-tangent chord distance: |t_a − t_b| = 2·sin(θ/2) where θ is
    // the angle between the unit tangents.
    if (my_tangent - other_tangent).magnitude() > tolerance.chord_threshold() {
        return Continuity::G0;
    }

    // Check G2
    let my_curvature = my_point.curvature().unwrap_or(0.0);
    let other_curvature = other_point.curvature().unwrap_or(0.0);

    if (my_curvature - other_curvature).abs() > tolerance.distance() {
        return Continuity::G1;
    }

    // Check G3 if both have torsion
    match (my_point.torsion(), other_point.torsion()) {
        (Some(my_torsion), Some(other_torsion)) => {
            if (my_torsion - other_torsion).abs() > tolerance.distance() {
                Continuity::G2
            } else {
                Continuity::G3
            }
        }
        _ => Continuity::G2,
    }
}

impl Curve for Arc {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let t = self.range.clamp(t);
        let angle = self.angle_at(t);
        let (sin_a, cos_a) = angle.sin_cos();

        let y_axis = self.y_axis();

        // Position on circle
        let local_pos = self.x_axis * (self.radius * cos_a) + y_axis * (self.radius * sin_a);
        let position = self.center + local_pos;

        // First derivative (tangent)
        let derivative1 = self.x_axis * (-self.radius * sin_a * self.sweep_angle)
            + y_axis * (self.radius * cos_a * self.sweep_angle);

        // Second derivative
        let derivative2 = self.x_axis
            * (-self.radius * cos_a * self.sweep_angle * self.sweep_angle)
            + y_axis * (-self.radius * sin_a * self.sweep_angle * self.sweep_angle);

        // Third derivative
        let derivative3 = self.x_axis * (self.radius * sin_a * self.sweep_angle.powi(3))
            + y_axis * (-self.radius * cos_a * self.sweep_angle.powi(3));

        Ok(CurvePoint {
            position,
            derivative1,
            derivative2: Some(derivative2),
            derivative3: Some(derivative3),
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let t = self.range.clamp(t);
        let angle = self.angle_at(t);
        let (sin_a, cos_a) = angle.sin_cos();
        let y_axis = self.y_axis();

        let mut result = Vec::with_capacity(order + 1);

        // Position
        let local_pos = self.x_axis * (self.radius * cos_a) + y_axis * (self.radius * sin_a);
        result.push(self.center + local_pos);

        if order >= 1 {
            // First derivative
            result.push(
                self.x_axis * (-self.radius * sin_a * self.sweep_angle)
                    + y_axis * (self.radius * cos_a * self.sweep_angle),
            );
        }

        if order >= 2 {
            // Second derivative
            result.push(
                self.x_axis * (-self.radius * cos_a * self.sweep_angle.powi(2))
                    + y_axis * (-self.radius * sin_a * self.sweep_angle.powi(2)),
            );
        }

        if order >= 3 {
            // Third derivative
            result.push(
                self.x_axis * (self.radius * sin_a * self.sweep_angle.powi(3))
                    + y_axis * (-self.radius * cos_a * self.sweep_angle.powi(3)),
            );
        }

        // Higher derivatives follow the pattern
        for n in 4..=order {
            // Sign cycles {+, -, -, +} every 4 derivatives (d^n/dx^n cos/sin pattern)
            let sign = match n % 4 {
                0 | 3 => 1.0,
                _ => -1.0,
            };
            let (sin_part, cos_part) = if n % 2 == 0 {
                (cos_a, sin_a)
            } else {
                (sin_a, cos_a)
            };

            result.push(
                self.x_axis * (sign * self.radius * sin_part * self.sweep_angle.powi(n as i32))
                    + y_axis * (sign * self.radius * cos_part * self.sweep_angle.powi(n as i32)),
            );
        }

        Ok(result)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        (self.sweep_angle.abs() - consts::TWO_PI).abs() < consts::EPSILON
    }

    fn is_periodic(&self) -> bool {
        self.is_closed()
    }

    fn period(&self) -> Option<f64> {
        if self.is_periodic() {
            Some(1.0)
        } else {
            None
        }
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        true
    }

    fn get_plane(&self, _tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        crate::primitives::surface::Plane::from_point_normal(self.center, self.normal).ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(self.turned_round())
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        self.transformed_arc(matrix)
            .map(|arc| Box::new(arc) as Box<dyn Curve>)
            .unwrap_or_else(|| {
                // Non-uniform / shearing motion: the image is a true
                // ellipse and cannot be carried as an analytic arc.
                // Fall back to the exact rational NURBS image.
                self.to_nurbs().transform(matrix)
            })
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);
        Ok(self.radius * self.sweep_angle.abs() * (t2 - t1).abs())
    }

    fn parameter_at_length(&self, length: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let total_length = self.radius * self.sweep_angle.abs();
        if total_length < consts::EPSILON {
            return Ok(0.0);
        }
        Ok((length / total_length).clamp(0.0, 1.0))
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let out = *point - self.center;
        let angle = out.dot(&self.y_axis()).atan2(out.dot(&self.x_axis));
        let round = conic::within_sweep(angle - self.start_angle, self.sweep_angle);
        let t = if self.sweep_angle == 0.0 {
            0.0
        } else {
            round / self.sweep_angle
        };
        Ok((t, self.point_at(t)?))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        match self.closest_point(point, tolerance) {
            Ok((t, closest)) => {
                if point.distance(&closest) < tolerance.distance() {
                    vec![t]
                } else {
                    vec![]
                }
            }
            Err(_) => vec![],
        }
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let t = self.range.clamp(t);
        let split_angle = self.angle_at(t);

        let first = Box::new(Arc {
            center: self.center,
            normal: self.normal,
            x_axis: self.x_axis,
            radius: self.radius,
            start_angle: self.start_angle,
            sweep_angle: self.sweep_angle * t,
            range: ParameterRange::unit(),
        });

        let second = Box::new(Arc {
            center: self.center,
            normal: self.normal,
            x_axis: self.x_axis,
            radius: self.radius,
            start_angle: split_angle,
            sweep_angle: self.sweep_angle * (1.0 - t),
            range: ParameterRange::unit(),
        });

        Ok((first, second))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);

        let start_angle = self.angle_at(t1);
        let sweep = self.sweep_angle * (t2 - t1);

        Ok(Box::new(Arc {
            center: self.center,
            normal: self.normal,
            x_axis: self.x_axis,
            radius: self.radius,
            start_angle,
            sweep_angle: sweep,
            range: ParameterRange::unit(),
        }))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        continuity(self, other, at_end, tolerance)
    }

    fn to_nurbs(&self) -> NurbsCurve {
        let (control_points, weights, knots) = conic::as_spline(
            self.center,
            self.x_axis * self.radius,
            self.y_axis() * self.radius,
            self.start_angle,
            self.sweep_angle,
        );
        NurbsCurve {
            degree: 2,
            control_points,
            weights,
            knots,
            range: self.range,
        }
    }

    fn type_name(&self) -> &'static str {
        "Arc"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        conic_box(
            self.center,
            self.x_axis * self.radius,
            self.y_axis() * self.radius,
            self.start_angle,
            self.start_angle + self.sweep_angle,
        )
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        match self.closest_point(point, tolerance) {
            Ok(result) => vec![result],
            Err(_) => vec![],
        }
    }

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        let facing = normal.normalize()?.dot(&self.normal.normalize()?);
        if facing.abs() < 1.0 - 1e-9 {
            return Err(MathError::InvalidParameter(
                "an arc is offset in its own plane".to_string(),
            ));
        }
        // To the left of an arc that turns left is its centre.
        let new_radius = self.radius - distance * facing.signum() * self.sweep_angle.signum();

        if new_radius <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Offset distance too large for arc radius".to_string(),
            ));
        }

        Ok(Box::new(Arc {
            center: self.center,
            normal: self.normal,
            x_axis: self.x_axis,
            radius: new_radius,
            start_angle: self.start_angle,
            sweep_angle: self.sweep_angle,
            range: self.range,
        }))
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

/// NURBS curve representation
#[derive(Debug, Clone)]
pub struct NurbsCurve {
    pub degree: usize,
    pub control_points: Vec<Point3>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub range: ParameterRange,
}

impl NurbsCurve {
    /// Create new NURBS curve.
    ///
    /// Construction is delegated to `math::nurbs::NurbsCurve::new`, which
    /// performs the canonical NURBS validation — control-point / weight
    /// length agreement, strictly positive and finite weights, and a
    /// monotone knot vector of length `n + degree + 1`. Centralising the
    /// rules in the math layer eliminates the prior duplicated checks
    /// here and additionally guards against zero / negative / non-finite
    /// weights, which the previous primitives-layer validator silently
    /// accepted.
    pub fn new(
        degree: usize,
        control_points: Vec<Point3>,
        weights: Vec<f64>,
        knots: Vec<f64>,
    ) -> MathResult<Self> {
        let m = crate::math::nurbs::NurbsCurve::new(control_points, weights, knots, degree)
            .map_err(|e| MathError::InvalidParameter(e.to_string()))?;
        Self::from_math_curve(m)
    }

    /// Create from B-spline (no weights)
    pub fn from_bspline(
        degree: usize,
        control_points: Vec<Point3>,
        knots: Vec<f64>,
    ) -> MathResult<Self> {
        let weights = vec![1.0; control_points.len()];
        Self::new(degree, control_points, weights, knots)
    }

    /// Create from B-spline (no weights) - alias for compatibility
    pub fn bspline(
        degree: usize,
        control_points: Vec<Point3>,
        knots: Vec<f64>,
    ) -> MathResult<Self> {
        Self::from_bspline(degree, control_points, knots)
    }

    /// This curve read in place by the maths layer.
    #[inline]
    pub(crate) fn view(&self) -> MathResult<crate::math::spline_view::CurveView<'_>> {
        crate::math::spline_view::CurveView::new(
            self.degree,
            &self.control_points,
            &self.weights,
            &self.knots,
        )
    }

    /// Build a transient `math::nurbs::NurbsCurve` from this curve's fields.
    ///
    /// Used by the thin adapter layer: the math-layer NURBS owns the
    /// authoritative numerical algorithms (split, subcurve, arc length,
    /// closest-point) and the primitives layer delegates to it. Each call
    /// clones the field vectors — the adapter is stateless.
    ///
    /// For what makes a new curve; what only reads this one goes through
    /// [`Self::view`], which copies nothing.
    fn to_math_curve(&self) -> MathResult<crate::math::nurbs::NurbsCurve> {
        crate::math::nurbs::NurbsCurve::new(
            self.control_points.clone(),
            self.weights.clone(),
            self.knots.clone(),
            self.degree,
        )
        .map_err(|e| MathError::InvalidParameter(e.to_string()))
    }

    /// The same curve over the same parameters with its knot vector clamped
    /// ([`crate::math::nurbs::NurbsCurve::clamped`]).
    pub fn clamped(&self) -> MathResult<Self> {
        Self::from_math_curve(self.to_math_curve()?.clamped()?)
    }

    /// Wrap a `math::nurbs::NurbsCurve` result back into `primitives::NurbsCurve`.
    ///
    /// The resulting curve's `range` spans `[knots[degree], knots[n]]`, the
    /// natural domain of a clamped NURBS curve. The math layer already
    /// validated the field shapes when building `m`, so this constructor
    /// skips re-validation and assembles the struct directly — going back
    /// through `Self::new` would re-enter the math-layer validator (a
    /// no-op for already-valid input) and would also cause unbounded
    /// recursion now that `Self::new` itself delegates construction to
    /// the math layer.
    fn from_math_curve(m: crate::math::nurbs::NurbsCurve) -> MathResult<Self> {
        let knots = m.knots.values().to_vec();
        let degree = m.degree;
        let n = m.control_points.len();
        if knots.len() <= n {
            return Err(MathError::InvalidParameter(
                "knot vector shorter than expected for math NurbsCurve".to_string(),
            ));
        }
        let range = ParameterRange::new(knots[degree], knots[n]);
        Ok(Self {
            degree,
            control_points: m.control_points,
            weights: m.weights,
            knots,
            range,
        })
    }
}

impl Curve for NurbsCurve {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let jet = self.view()?.jet(self.range.clamp(t), 3);
        let order = |k: usize| (!jet.degenerate).then(|| jet.d[k - 1]);
        Ok(CurvePoint {
            position: jet.point,
            derivative1: jet.d[0],
            derivative2: order(2),
            derivative3: order(3),
        })
    }

    /// The point alone: no derivative is worked out to be thrown away.
    fn point_at(&self, t: f64) -> MathResult<Point3> {
        Ok(self.view()?.point(self.range.clamp(t)))
    }

    fn tangent_at(&self, t: f64) -> MathResult<Vector3> {
        self.view()?.jet(self.range.clamp(t), 1).d[0].normalize()
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let jet = self.view()?.jet(self.range.clamp(t), order);
        let mut result = Vec::with_capacity(order + 1);
        result.push(jet.point);
        result.extend(jet.d.iter().take(order));
        result.resize(order + 1, Vector3::ZERO);
        Ok(result)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        let tol = Tolerance::from_distance(1e-10);
        // Its own ends, which its end control points are not where its knots
        // run past its domain.
        match (
            self.point_at(self.range.start),
            self.point_at(self.range.end),
        ) {
            (Ok(first), Ok(last)) => first.distance_squared(&last) < tol.distance_squared(),
            _ => false,
        }
    }

    fn is_linear(&self, tolerance: Tolerance) -> bool {
        // Delegate to math-layer collinearity test (identical algorithm,
        // single source of truth for the convex-hull linearity check).
        match self.view() {
            Ok(m) => m.is_linear(tolerance.distance()),
            Err(_) => self.control_points.len() < 3,
        }
    }

    fn is_planar(&self, tolerance: Tolerance) -> bool {
        // Delegate to math-layer best-fit-plane planarity test (single
        // source of truth for the convex-hull collinear/coplanar check).
        match self.to_math_curve() {
            Ok(m) => m.is_planar(tolerance.distance()),
            Err(_) => self.control_points.len() < 4,
        }
    }

    fn get_plane(&self, tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        if !self.is_planar(tolerance) {
            return None;
        }

        let (plane, found) = self.find_plane_from_points();
        if found {
            Some(plane)
        } else {
            None
        }
    }

    fn reversed(&self) -> Box<dyn Curve> {
        // Delegate to math-layer reversal (same k' = (u_min + u_max) - k
        // knot remap). On the degenerate empty-knot path the math layer
        // returns Err; fall back to an unchanged clone to preserve the
        // existing infallible Curve::reversed contract.
        match self
            .to_math_curve()
            .and_then(|m| {
                m.reversed()
                    .map_err(|e| MathError::InvalidParameter(e.to_string()))
            })
            .and_then(Self::from_math_curve)
        {
            Ok(rev) => Box::new(rev),
            Err(_) => Box::new(self.clone()),
        }
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        let transformed_points: Vec<_> = self
            .control_points
            .iter()
            .map(|p| matrix.transform_point(p))
            .collect();

        Box::new(NurbsCurve {
            degree: self.degree,
            control_points: transformed_points,
            weights: self.weights.clone(),
            knots: self.knots.clone(),
            range: self.range,
        })
    }

    fn arc_length_between(&self, t1: f64, t2: f64, tolerance: Tolerance) -> MathResult<f64> {
        Ok(self.view()?.length_between(
            self.range.clamp(t1),
            self.range.clamp(t2),
            tolerance.distance(),
        ))
    }

    fn parameter_at_length(&self, target_length: f64, tolerance: Tolerance) -> MathResult<f64> {
        Ok(self
            .view()?
            .parameter_at_length(target_length, tolerance.distance()))
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        Ok(self.view()?.closest_point(point))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        // Find all parameters where curve passes through point
        let mut results: Vec<f64> = Vec::new();

        for t_init in self.closest_point_seeds(point, 32) {
            if let Ok((t, p)) = self.closest_point_from_initial(point, t_init, tolerance) {
                if point.distance(&p) < tolerance.distance() {
                    // Check if this is a new solution
                    let t_val: f64 = t; // Help type inference
                    let is_new = results
                        .iter()
                        .all(|&t_existing| (t_val - t_existing).abs() > tolerance.distance());

                    if is_new {
                        results.push(t);
                    }
                }
            }
        }

        results
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        // Delegate to the math-layer NURBS curve. The math-layer `split`
        // implements Piegl-Tiller Algorithm 5.4 correctly; the previous
        // primitives-layer implementation used a `find_span` slice boundary
        // that dropped the shared split control point on every call.
        let t = self.range.clamp(t);
        let (left, right) = self.to_math_curve()?.split(t)?;
        Ok((
            Box::new(Self::from_math_curve(left)?),
            Box::new(Self::from_math_curve(right)?),
        ))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        // Delegate to math-layer subcurve (implemented on top of `split`).
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);
        let sub = self.to_math_curve()?.subcurve(t1, t2)?;
        Ok(Box::new(Self::from_math_curve(sub)?))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        continuity(self, other, at_end, tolerance)
    }

    fn to_nurbs(&self) -> NurbsCurve {
        self.clone()
    }

    fn type_name(&self) -> &'static str {
        "NURBS"
    }

    /// Its derivative's: the position is as good as its control points.
    fn evaluation_accuracy(&self, t: f64) -> f64 {
        self.view()
            .map_or(f64::EPSILON, |v| v.derivative_noise(self.range.clamp(t)))
    }

    /// The distinct interior knots: the curve is one polynomial (rational)
    /// piece between two of them.
    fn breakpoints(&self) -> Vec<f64> {
        let (lo, hi) = (
            self.range.start.min(self.range.end),
            self.range.start.max(self.range.end),
        );
        let mut out: Vec<f64> = Vec::new();
        for &k in &self.knots {
            if k > lo && k < hi && out.last().map_or(true, |&last| k > last) {
                out.push(k);
            }
        }
        out
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        // Delegate to math-layer bounding box (control-polygon AABB,
        // conservative bound by the convex-hull property of NURBS).
        // Falls back to a degenerate point at the origin only if the
        // adapter cannot construct a math curve, which requires a
        // non-empty control polygon — Self::new already enforces that.
        match self.view() {
            Ok(m) => m.bounding_box(),
            Err(_) => (Point3::ZERO, Point3::ZERO),
        }
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        // Every local foot of the perpendicular: the local solve from each
        // local minimum of a sample sweep over the curve's own domain.
        let mut results: Vec<(f64, Point3)> = Vec::new();

        for t_init in self.closest_point_seeds(point, 32) {
            if let Ok((t, p)) = self.closest_point_from_initial(point, t_init, tolerance) {
                // Check if this is a new solution
                let is_new = results
                    .iter()
                    .all(|(t_existing, _)| (t - t_existing).abs() > tolerance.distance());

                if is_new {
                    results.push((t, p));
                }
            }
        }

        results
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

impl NurbsCurve {
    /// This curve followed by `next`, as ONE exact NURBS: the two control
    /// polygons joined at the point where this curve ends and `next` starts,
    /// the junction knot repeated `degree` times (C0 there; every point of
    /// both curves kept). Both must be clamped and of one degree, and meet
    /// within `1e-9` of their scale. `None` otherwise.
    pub fn joined(&self, next: &NurbsCurve) -> Option<NurbsCurve> {
        let p = self.degree;
        if p == 0
            || next.degree != p
            || self.control_points.is_empty()
            || next.control_points.is_empty()
        {
            return None;
        }
        let (Some(&a_end), Some(&b_start)) =
            (self.control_points.last(), next.control_points.first())
        else {
            return None;
        };
        // The pieces must meet: one junction point.
        let scale = a_end.to_vec().magnitude().max(1.0);
        if (a_end - b_start).magnitude() > 1e-9 * scale {
            return None;
        }
        let (Some(&a_knot_end), Some(&b_knot_start)) = (self.knots.last(), next.knots.first())
        else {
            return None;
        };
        // Clamped: p + 1 equal knots at each end.
        if self.knots.len() < p + 1 || next.knots.len() < p + 1 {
            return None;
        }
        // Weights: scale `next` so its first weight equals this curve's last
        // (a homogeneous scaling of a rational curve leaves it unchanged).
        let (Some(&wa), Some(&wb)) = (self.weights.last(), next.weights.first()) else {
            return None;
        };
        if !(wa > 0.0 && wb > 0.0) {
            return None;
        }
        let w_scale = wa / wb;
        let mut control_points = self.control_points.clone();
        control_points.extend(next.control_points.iter().skip(1).copied());
        let mut weights = self.weights.clone();
        weights.extend(next.weights.iter().skip(1).map(|w| w * w_scale));
        // This curve's knots without its last one (leaving p copies of its end
        // knot), then `next`'s shifted to start there, without its first p + 1.
        let shift = a_knot_end - b_knot_start;
        let mut knots: Vec<f64> = self.knots[..self.knots.len() - 1].to_vec();
        knots.extend(next.knots.iter().skip(p + 1).map(|k| k + shift));
        NurbsCurve::new(p, control_points, weights, knots).ok()
    }
}

impl NurbsCurve {
    /// Find plane from first three non-collinear control points.
    ///
    /// Delegates the numerical search to `math::nurbs::NurbsCurve::best_fit_plane`
    /// (the single source of truth for the control-polygon planar fit) and
    /// then wraps the resulting `(origin, normal)` pair in a primitives-layer
    /// `Plane`. Returns `(plane, true)` when a non-degenerate plane is found
    /// and `(fallback_plane, false)` when all control points are collinear,
    /// preserving the caller's existing two-tuple contract.
    fn find_plane_from_points(&self) -> (crate::primitives::surface::Plane, bool) {
        use crate::primitives::surface::Plane;

        if let Ok(m) = self.to_math_curve() {
            if let Some((origin, normal)) = m.best_fit_plane() {
                if let Ok(plane) = Plane::from_point_normal(origin, normal) {
                    return (plane, true);
                }
            }
        }

        // Collinear (or unreachable construction failure): construct an
        // arbitrary plane through the first control point along a vector
        // perpendicular to the polygon's first chord.
        let p0 = self.control_points[0];
        let dir = (self.control_points[1] - p0)
            .normalize()
            .unwrap_or(Vector3::X);
        let normal = dir.perpendicular();
        let plane = Plane::from_point_normal(p0, normal).unwrap_or_else(|_| Plane::xy(0.0));
        (plane, false)
    }

    /// Insert knot using Boehm's algorithm.
    ///
    /// Delegates to the math-layer NURBS curve, which owns the corrected
    /// Boehm implementation (primitives layer is a pure adapter). The
    /// math-layer algorithm is the single source of truth for the knot
    /// insertion control-point remap `Q[i] = α·P[i] + (1-α)·P[i-1]`.
    pub fn insert_knot(&mut self, u: f64, times: usize) -> MathResult<()> {
        if u <= self.knots[self.degree] || u >= self.knots[self.control_points.len()] {
            return Err(MathError::InvalidParameter(
                "Knot value outside valid range".to_string(),
            ));
        }

        let mut m = self.to_math_curve()?;
        m.insert_knot(u, times)
            .map_err(|e| MathError::InvalidParameter(e.to_string()))?;

        self.control_points = m.control_points;
        self.weights = m.weights;
        self.knots = m.knots.values().to_vec();

        Ok(())
    }

    /// Closest point from initial guess
    fn closest_point_from_initial(
        &self,
        point: &Point3,
        t_init: f64,
        tolerance: Tolerance,
    ) -> MathResult<(f64, Point3)> {
        // Newton on g(t) = (C(t) - P) · C'(t) over the curve's OWN domain
        // (not 0..1: a STEP spline carries its knot values), with
        // g'(t) = |C'|² + (C - P) · C''. Where g' is not positive the step
        // would climb toward a distance MAXIMUM; a gradient step on the
        // squared distance is taken instead. (The former loop mixed signs --
        // (P - C)·C' against |C'|² + (P - C)·C'' -- and clamped to 0..1, so
        // on a rational circle it returned the point opposite the target.)
        let range = self.parameter_range();
        let (lo, hi) = (range.start.min(range.end), range.start.max(range.end));
        let span = (hi - lo).max(f64::MIN_POSITIVE);
        let mut t = t_init.clamp(lo, hi);
        for _ in 0..40 {
            let eval = self.evaluate(t)?;
            let d = eval.position - *point;
            let c1 = eval.derivative1;
            let g = d.dot(&c1);
            if g.abs() < tolerance.distance() * c1.magnitude().max(f64::MIN_POSITIVE) * 1e-3 {
                break;
            }
            let curvature_term = eval.derivative2.map_or(0.0, |c2| d.dot(&c2));
            let dg = c1.magnitude_squared() + curvature_term;
            let step = if dg > consts::EPSILON {
                g / dg
            } else {
                let c1_sq = c1.magnitude_squared();
                if c1_sq <= consts::EPSILON {
                    break;
                }
                g / c1_sq
            };
            let next = (t - step).clamp(lo, hi);
            if (next - t).abs() <= span * 1e-15 {
                break;
            }
            t = next;
        }

        let closest = self.point_at(t)?;
        Ok((t, closest))
    }

    /// Starting parameters for the local closest-point solve: every local
    /// minimum of the distance to `point` over `samples + 1` samples spread
    /// over the curve's own domain (its ends included).
    fn closest_point_seeds(&self, point: &Point3, samples: usize) -> Vec<f64> {
        let range = self.parameter_range();
        let n = samples.max(2);
        let ts: Vec<f64> = (0..=n)
            .map(|i| range.start + (range.end - range.start) * i as f64 / n as f64)
            .collect();
        let d: Vec<f64> = ts
            .iter()
            .map(|&t| {
                self.point_at(t)
                    .map(|q| (q - *point).magnitude())
                    .unwrap_or(f64::INFINITY)
            })
            .collect();
        (0..=n)
            .filter(|&i| {
                let left = if i == 0 { f64::INFINITY } else { d[i - 1] };
                let right = if i == n { f64::INFINITY } else { d[i + 1] };
                d[i] <= left && d[i] <= right
            })
            .map(|i| ts[i])
            .collect()
    }

    /// A NURBS curve of `degree` (at most) through every one of `points`, in
    /// order: global interpolation (Piegl & Tiller, The NURBS Book, A9.1) --
    /// chord-length parameters, averaged knots, and the collocation system
    /// solved for the control points.
    ///
    /// This used to take the points AS the control points, so the curve cut
    /// inside them by about curvature x spacing^2 (3.1e-3 on a 10 mm helix
    /// sampled every 0.4 mm): every marched intersection edge built on it lay
    /// that far off the surfaces it was traced on (2026-12-10). The
    /// collocation matrix of a B-spline basis is banded (bandwidth `degree`)
    /// and totally positive, so elimination without pivoting is stable and
    /// costs O(n·degree²). Falls back to the control-polygon curve only when
    /// the points do not admit chord-length parameters (all coincident).
    ///
    /// A point far closer to its neighbour than the neighbouring spacing is
    /// interpolated through no longer (see [`Self::without_near_duplicates`]):
    /// such a pair carries no shape, and through it the system multiplies the
    /// points' own noise into a swing off their curve.
    pub fn fit_to_points(points: &[Point3], degree: usize, _tolerance: f64) -> MathResult<Self> {
        if points.len() < 2 {
            return Err(MathError::InvalidParameter(
                "Need at least 2 points to fit curve".to_string(),
            ));
        }
        let thinned = Self::without_near_duplicates(points);
        if thinned.len() >= 2 {
            if let Some(interpolated) = Self::interpolate_points(&thinned, degree) {
                return Ok(interpolated);
            }
        }

        // The points as control points (only when interpolation is undefined).
        let n = points.len();
        let actual_degree = degree.min(n - 1);

        // Create clamped uniform knot vector of length `n + actual_degree + 1`.
        //
        // Layout (Piegl-Tiller, eq. 9.8):
        //   [0]^(p+1)  ++  [i/(num_internal+1) for i=1..=num_internal]  ++  [1]^(p+1)
        //
        // The earlier implementation used `for i in 1..num_internal` and
        // divided by `num_internal`, producing only `num_internal - 1`
        // interior knots and leaving the vector short by one entry — this
        // tripped `Invalid knot vector length` for any fit with ≥ 5
        // points at degree 3 (e.g. fillet rolling-ball spines).
        let mut knots = Vec::with_capacity(n + actual_degree + 1);
        knots.resize(actual_degree + 1, 0.0);
        let num_internal = n - actual_degree - 1;
        for i in 1..=num_internal {
            knots.push(i as f64 / (num_internal + 1) as f64);
        }
        knots.resize(knots.len() + actual_degree + 1, 1.0);

        // Equal weights for rational curve
        let weights = vec![1.0; n];

        NurbsCurve::new(actual_degree, points.to_vec(), weights, knots)
    }

    /// `points` without those that sit a tiny fraction of the local spacing
    /// from the point before them: a chord shorter than
    /// `NEAR_DUPLICATE_RATIO` times the chord after it (an adaptive march
    /// changes its step by a small factor; a jump of ten is a boundary hit
    /// landing a hair from a step, 9e-5 beside 0.16 on a NURBS barrel,
    /// 2026-12-10). The first and last points always stay: a short last chord
    /// drops the point before the last instead. The curve through the rest
    /// passes within that fraction of a chord of every dropped point.
    fn without_near_duplicates(points: &[Point3]) -> Vec<Point3> {
        const NEAR_DUPLICATE_RATIO: f64 = 0.1;
        let n = points.len();
        if n < 3 {
            return points.to_vec();
        }
        let mut kept: Vec<Point3> = Vec::with_capacity(n);
        kept.push(points[0]);
        for i in 1..n - 1 {
            let Some(&last) = kept.last() else {
                break;
            };
            let short = last.distance(&points[i]);
            let next = points[i].distance(&points[i + 1]);
            if short < NEAR_DUPLICATE_RATIO * next {
                continue;
            }
            kept.push(points[i]);
        }
        let end = points[n - 1];
        if kept.len() >= 2 {
            let last = kept[kept.len() - 1];
            let before = kept[kept.len() - 2];
            if last.distance(&end) < NEAR_DUPLICATE_RATIO * before.distance(&last) {
                kept.pop();
            }
        }
        kept.push(end);
        kept
    }

    /// Global interpolation through `points` (see [`Self::fit_to_points`]);
    /// `None` when the points have no chord length or the system is singular.
    fn interpolate_points(points: &[Point3], degree: usize) -> Option<Self> {
        let n = points.len();
        let p = degree.min(n - 1).max(1);
        let params = spline_fit::chord_parameters(points)?;
        let (control_points, knots) = spline_fit::interpolate(points, &params, p).ok()?;
        NurbsCurve::new(p, control_points, vec![1.0; n], knots).ok()
    }
}

/// Curve storage for managing multiple curves
#[derive(Debug)]
pub struct CurveStore {
    curves: Vec<Box<dyn Curve>>,
    next_id: CurveId,
}

impl CurveStore {
    /// Create new curve store
    pub fn new() -> Self {
        Self {
            curves: Vec::new(),
            next_id: 0,
        }
    }

    /// Deep copy of this store for the F2-δ ModelSnapshot primitive.
    /// Trait-object curves are cloned through `Curve::clone_box`; the
    /// resulting `Vec` owns its own heap allocations independent of
    /// the original.
    pub(crate) fn deep_copy(&self) -> Self {
        Self {
            curves: self.curves.iter().map(|c| c.clone_box()).collect(),
            next_id: self.next_id,
        }
    }

    /// Add a curve
    pub fn add(&mut self, curve: Box<dyn Curve>) -> CurveId {
        let id = self.next_id;
        self.curves.push(curve);
        self.next_id += 1;
        id
    }

    /// Get curve by ID
    pub fn get(&self, id: CurveId) -> Option<&dyn Curve> {
        self.curves.get(id as usize).map(|c| c.as_ref())
    }

    /// Get mutable curve by ID
    pub fn get_mut(&mut self, id: CurveId) -> Option<&mut Box<dyn Curve>> {
        self.curves.get_mut(id as usize)
    }

    /// Get number of curves
    pub fn len(&self) -> usize {
        self.curves.len()
    }

    /// Check if empty
    pub fn is_empty(&self) -> bool {
        self.curves.is_empty()
    }

    /// Iterate over all curves with their IDs
    pub fn iter(&self) -> impl Iterator<Item = (CurveId, &dyn Curve)> {
        self.curves
            .iter()
            .enumerate()
            .map(|(id, curve)| (id as CurveId, curve.as_ref()))
    }

    /// Clone a curve by ID and add it to this store
    pub fn clone_curve(&mut self, id: CurveId) -> Option<CurveId> {
        if let Some(curve) = self.get(id) {
            let cloned = curve.clone_box();
            Some(self.add(cloned))
        } else {
            None
        }
    }

    /// Transfer curves from another store
    pub fn transfer_from(
        &mut self,
        other: &CurveStore,
        curve_ids: &[CurveId],
    ) -> Vec<(CurveId, CurveId)> {
        let mut id_map = Vec::new();
        for &old_id in curve_ids {
            if let Some(curve) = other.get(old_id) {
                let cloned = curve.clone_box();
                let new_id = self.add(cloned);
                id_map.push((old_id, new_id));
            }
        }
        id_map
    }
}

/// Circle curve - convenience wrapper around Arc for full circles
#[derive(Debug, Clone)]
pub struct Circle {
    arc: Arc,
}

impl Circle {
    /// The arc it is, all the way round.
    pub fn arc(&self) -> &Arc {
        &self.arc
    }

    /// The circle `arc` is, which goes all the way round.
    pub fn from_arc(arc: Arc) -> Self {
        Self { arc }
    }

    /// Create a new circle
    pub fn new(center: Point3, normal: Vector3, radius: f64) -> MathResult<Self> {
        let arc = Arc::new(center, normal, radius, 0.0, consts::TWO_PI)?;
        Ok(Self { arc })
    }

    /// A circle whose parameter 0 (and 1) sits at `start`: the point on the
    /// circle in the direction of `start` from the centre. A closed edge
    /// that begins and ends at a vertex must run from that vertex; a circle
    /// starting at the kernel's own reference direction instead made a face
    /// outline jump from the vertex to that point and back.
    pub fn new_starting_at(
        center: Point3,
        normal: Vector3,
        radius: f64,
        start: Point3,
    ) -> MathResult<Self> {
        let probe = Arc::new(center, normal, radius, 0.0, consts::TWO_PI)?;
        let d = start - center;
        let y_axis = probe.normal.cross(&probe.x_axis);
        let angle = d.dot(&y_axis).atan2(d.dot(&probe.x_axis));
        let arc = Arc::new(center, normal, radius, angle, consts::TWO_PI)?;
        Ok(Self { arc })
    }

    /// Get center point
    pub fn center(&self) -> Point3 {
        self.arc.center
    }

    /// Get normal vector
    pub fn normal(&self) -> Vector3 {
        self.arc.normal
    }

    /// Get radius
    pub fn radius(&self) -> f64 {
        self.arc.radius
    }

    /// Get the parametric origin direction (the unit `x_axis` at which
    /// `t = 0` sits). For a `+Z` normal this is `+X` by the canonical CAD
    /// convention (see `Arc::new`), which is NOT `normal.perpendicular()`
    /// in general — callers that must align a seam with the circle's
    /// `t = 0` (e.g. cylinder topology) need this exact direction.
    pub fn x_axis(&self) -> Vector3 {
        self.arc.x_axis
    }
}

impl Curve for Circle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        self.arc.evaluate(t)
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        self.arc.evaluate_derivatives(t, order)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.arc.parameter_range()
    }

    fn is_closed(&self) -> bool {
        true
    }

    fn is_periodic(&self) -> bool {
        true
    }

    fn period(&self) -> Option<f64> {
        Some(1.0)
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        false
    }

    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        true
    }

    fn get_plane(&self, tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        self.arc.get_plane(tolerance)
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(Circle {
            arc: self.arc.turned_round(),
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        // A circle maps to a circle under any similarity (rigid motion +
        // uniform scale). Preserve the `Circle` type — delegating to
        // `Arc::transform` would re-type the rim as an `Arc`, breaking
        // `select_edge(curve_kind = circle)` after a translate/rotate.
        // Only a non-uniform/shear motion (genuine ellipse image) falls
        // back to the rational NURBS curve.
        match self.arc.transformed_arc(matrix) {
            Some(arc) => Box::new(Circle { arc }),
            None => self.arc.to_nurbs().transform(matrix),
        }
    }

    fn arc_length_between(&self, t1: f64, t2: f64, tolerance: Tolerance) -> MathResult<f64> {
        self.arc.arc_length_between(t1, t2, tolerance)
    }

    fn arc_length(&self, _tolerance: Tolerance) -> f64 {
        consts::TWO_PI * self.arc.radius
    }

    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64> {
        self.arc.parameter_at_length(length, tolerance)
    }

    fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        self.arc.closest_point(point, tolerance)
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        self.arc.parameters_at_point(point, tolerance)
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        self.arc.split(t)
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        self.arc.subcurve(t1, t2)
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        self.arc.check_continuity(other, at_end, tolerance)
    }

    fn to_nurbs(&self) -> NurbsCurve {
        self.arc.to_nurbs()
    }

    fn type_name(&self) -> &'static str {
        "Circle"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        self.arc.bounding_box()
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        self.arc.project_point(point, tolerance)
    }

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        self.arc.offset(distance, normal)
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

/// Ellipse curve implementation
#[derive(Debug, Clone)]
pub struct Ellipse {
    /// Center of the ellipse
    pub center: Point3,
    /// Major axis direction (normalized)
    pub major_axis: Vector3,
    /// Minor axis direction (normalized)  
    pub minor_axis: Vector3,
    /// Major axis length (semi-major axis)
    pub major_length: f64,
    /// Minor axis length (semi-minor axis)
    pub minor_length: f64,
    /// Parameter range [0, 2π]
    pub range: ParameterRange,
}

impl Ellipse {
    /// Create a new ellipse
    pub fn new(
        center: Point3,
        major_axis: Vector3,
        minor_axis: Vector3,
        major_length: f64,
        minor_length: f64,
    ) -> MathResult<Self> {
        if major_length <= 0.0 || minor_length <= 0.0 {
            return Err(MathError::InvalidParameter(
                "Ellipse axes must be positive".to_string(),
            ));
        }

        let major_normalized = major_axis.normalize()?;
        let minor_normalized = minor_axis.normalize()?;

        // Ensure axes are orthogonal
        if major_normalized.dot(&minor_normalized).abs() > 1e-10 {
            return Err(MathError::InvalidParameter(
                "Ellipse axes must be orthogonal".to_string(),
            ));
        }

        Ok(Self {
            center,
            major_axis: major_normalized,
            minor_axis: minor_normalized,
            major_length,
            minor_length,
            range: ParameterRange::new(0.0, consts::TWO_PI),
        })
    }

    /// Get center point
    pub fn center(&self) -> Point3 {
        self.center
    }

    /// Get major axis direction
    pub fn major_axis(&self) -> Vector3 {
        self.major_axis
    }

    /// Get minor axis direction
    pub fn minor_axis(&self) -> Vector3 {
        self.minor_axis
    }

    /// Get major axis length
    pub fn major_length(&self) -> f64 {
        self.major_length
    }

    /// Get minor axis length
    pub fn minor_length(&self) -> f64 {
        self.minor_length
    }
}

impl Curve for Ellipse {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let cos_t = t.cos();
        let sin_t = t.sin();

        let position = self.center
            + self.major_axis * (self.major_length * cos_t)
            + self.minor_axis * (self.minor_length * sin_t);

        let tangent = self.major_axis * (-self.major_length * sin_t)
            + self.minor_axis * (self.minor_length * cos_t);

        // Compute second derivative for ellipse
        let accel = self.major_axis * (-self.major_length * cos_t)
            + self.minor_axis * (-self.minor_length * sin_t);

        Ok(CurvePoint {
            position,
            derivative1: tangent,
            derivative2: Some(accel),
            derivative3: None, // Third derivative is constant for ellipse
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let mut derivatives = Vec::with_capacity(order + 1);

        let cos_t = t.cos();
        let sin_t = t.sin();

        // The 0th "derivative" is the position itself — every other curve impl
        // (Arc, Line, NURBS) pushes it at index 0. Omitting it made
        // evaluate_derivatives(t, 0) return an EMPTY Vec and shifted every higher
        // derivative down by one index.
        let local_pos = self.major_axis * (self.major_length * cos_t)
            + self.minor_axis * (self.minor_length * sin_t);
        derivatives.push(self.center + local_pos);

        // n-th derivative (n >= 1): the major (cos) term differentiates as
        // cos(t + nπ/2), the minor (sin) term as sin(t + nπ/2). The two axes are
        // 90° out of phase, so the old code's single shared trig factor was wrong
        // from the 3rd derivative onward.
        for n in 1..=order {
            let (major_trig, minor_trig) = match n % 4 {
                0 => (cos_t, sin_t),
                1 => (-sin_t, cos_t),
                2 => (-cos_t, -sin_t),
                _ => (sin_t, -cos_t),
            };
            derivatives.push(
                self.major_axis * (self.major_length * major_trig)
                    + self.minor_axis * (self.minor_length * minor_trig),
            );
        }

        Ok(derivatives)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        // Closed only when the range spans the whole ellipse; an imported
        // edge trims it to an arc.
        (self.range.end - self.range.start - consts::TWO_PI).abs() < 1e-9
    }

    fn is_periodic(&self) -> bool {
        true
    }

    fn is_planar(&self, _tolerance: Tolerance) -> bool {
        true
    }

    fn get_plane(&self, _tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        let normal = self.major_axis.cross(&self.minor_axis);
        crate::primitives::surface::Plane::from_point_normal(self.center, normal).ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        // Turning the minor axis over makes `t` run as `-t` did. A whole
        // ellipse is whole over the same range; a trimmed one is over its
        // range turned round.
        let mut back = self.clone();
        back.minor_axis = -self.minor_axis;
        if !self.is_closed() {
            back.range = ParameterRange::new(-self.range.end, -self.range.start);
        }
        Box::new(back)
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        let major = matrix.transform_vector(&(self.major_axis * self.major_length));
        let minor = matrix.transform_vector(&(self.minor_axis * self.minor_length));
        let (a, b) = (major.magnitude(), minor.magnitude());
        // The axes stay the axes unless the motion shears them; then the
        // image is an ellipse with others, and its spline form carries it.
        if a > 0.0 && b > 0.0 && major.dot(&minor).abs() <= 1e-12 * a * b {
            Box::new(Ellipse {
                center: matrix.transform_point(&self.center),
                major_axis: major / a,
                minor_axis: minor / b,
                major_length: a,
                minor_length: b,
                range: self.range,
            })
        } else {
            self.to_nurbs().transform(matrix)
        }
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let to = |t| conic::ellipse_length_to(self.major_length, self.minor_length, t);
        Ok((to(t2) - to(t1)).abs())
    }

    fn arc_length(&self, tolerance: Tolerance) -> f64 {
        self.arc_length_between(self.range.start, self.range.end, tolerance)
            .unwrap_or(0.0)
    }

    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64> {
        if length <= 0.0 {
            return Ok(self.range.start);
        }
        if length >= self.arc_length(tolerance) {
            return Ok(self.range.end);
        }
        Ok(conic::ellipse_parameter_at_length(
            self.major_length,
            self.minor_length,
            self.range.start,
            length,
        ))
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let out = *point - self.center;
        let t = conic::ellipse_nearest(
            self.major_length,
            self.minor_length,
            out.dot(&self.major_axis),
            out.dot(&self.minor_axis),
            self.range.start,
            self.range.end,
        );
        Ok((t, self.point_at(t)?))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        match self.closest_point(point, tolerance) {
            Ok((t, on)) if on.distance(point) <= tolerance.distance() => vec![t],
            _ => vec![],
        }
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let t = self.range.clamp(t);
        Ok((
            self.subcurve(self.range.start, t)?,
            self.subcurve(t, self.range.end)?,
        ))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let mut part = self.clone();
        part.range = ParameterRange::new(self.range.clamp(t1), self.range.clamp(t2));
        Ok(Box::new(part))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        continuity(self, other, at_end, tolerance)
    }

    /// The range of the ellipse, as a spline over `[0, 1]`.
    fn to_nurbs(&self) -> NurbsCurve {
        let (control_points, weights, knots) = conic::as_spline(
            self.center,
            self.major_axis * self.major_length,
            self.minor_axis * self.minor_length,
            self.range.start,
            self.range.end - self.range.start,
        );
        NurbsCurve {
            degree: 2,
            control_points,
            weights,
            knots,
            range: ParameterRange::unit(),
        }
    }

    fn type_name(&self) -> &'static str {
        "Ellipse"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        conic_box(
            self.center,
            self.major_axis * self.major_length,
            self.minor_axis * self.minor_length,
            self.range.start,
            self.range.end,
        )
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        if let Ok((t, proj_point)) = self.closest_point(point, tolerance) {
            vec![(t, proj_point)]
        } else {
            vec![]
        }
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }

    fn is_linear(&self, _tolerance: Tolerance) -> bool {
        // An ellipse is never linear unless degenerate
        false
    }
}

// ---------------------------------------------------------------------------
// Polyline — piecewise-linear composite curve through N+1 vertices.
//
// Background. Sketcher polylines used to lower to N independent `Line`
// edges. After extrusion that produces 3N short edges per loop (N bottom,
// N top, N vertical), and each horizontal edge spans a single segment.
// Highlighting one of those edges via `sample_edge_polyline` returns 32
// points along a single short segment — visually indistinguishable from
// a single tessellation triangle's edge, which made hover/select feedback
// on polyline extrusions look broken.
//
// Sharing one `Polyline` curve across all N edges of a loop lets the WS
// edge-highlight path walk the full parameter range and return samples
// for the entire outline regardless of which segment the user picked.
// The edges themselves remain (so corner vertices stay snappable and
// per-segment side faces still partition cleanly), but the geometry they
// reference is a single composite curve.
// ---------------------------------------------------------------------------

/// Piecewise-linear curve through an ordered sequence of vertices.
///
/// A polyline carries N segments between N+1 vertices. Parameterised
/// `[0, 1]` with uniform parameter spacing across segments — i.e.
/// `t = i / N` lands exactly on `vertices[i]`. Closed polylines repeat
/// the first vertex as the last; `is_closed()` detects this.
#[derive(Debug, Clone)]
pub struct Polyline {
    pub vertices: Vec<Point3>,
    pub range: ParameterRange,
}

impl Polyline {
    /// Create a polyline from at least two vertices.
    pub fn new(vertices: Vec<Point3>) -> MathResult<Self> {
        if vertices.len() < 2 {
            return Err(MathError::InvalidParameter(format!(
                "Polyline requires at least 2 vertices, got {}",
                vertices.len()
            )));
        }
        Ok(Self {
            vertices,
            range: ParameterRange::unit(),
        })
    }

    /// Number of straight segments in the polyline.
    #[inline]
    pub fn segment_count(&self) -> usize {
        // Constructor guarantees `vertices.len() >= 2`, so this is ≥ 1.
        self.vertices.len() - 1
    }

    /// Length of the i-th segment (panics if `i` out of range — caller's
    /// responsibility, mirrors the curve module's indexing convention
    /// noted at the top of this file).
    #[inline]
    fn segment_length(&self, i: usize) -> f64 {
        (self.vertices[i + 1] - self.vertices[i]).magnitude()
    }

    /// Sum of all segment lengths.
    fn total_length(&self) -> f64 {
        (0..self.segment_count())
            .map(|i| self.segment_length(i))
            .sum()
    }

    /// Map `t ∈ [0, 1]` to `(segment_index, local_t ∈ [0, 1])`.
    ///
    /// Uniform parameter distribution: each segment owns an equal slice
    /// `[i/N, (i+1)/N]` of the global parameter regardless of segment
    /// length. This matches the typical sketcher mental model (vertex
    /// indices are equally spaced in t) and keeps `evaluate` cheap.
    fn locate(&self, t: f64) -> (usize, f64) {
        let n = self.segment_count();
        let t = t.clamp(0.0, 1.0);
        let scaled = t * n as f64;
        let mut idx = scaled.floor() as usize;
        if idx >= n {
            idx = n - 1;
        }
        let local = scaled - idx as f64;
        (idx, local)
    }
}

impl Curve for Polyline {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn evaluate(&self, t: f64) -> MathResult<CurvePoint> {
        let t = self.range.clamp(t);
        let (idx, local) = self.locate(t);
        let p0 = self.vertices[idx];
        let p1 = self.vertices[idx + 1];
        let dir = p1 - p0;
        // First-derivative wrt outer `t`: chain rule scales by N because
        // each segment owns `1/N` of the parameter range.
        let outer_deriv = dir * self.segment_count() as f64;
        Ok(CurvePoint {
            position: p0 + dir * local,
            derivative1: outer_deriv,
            derivative2: Some(Vector3::ZERO),
            derivative3: Some(Vector3::ZERO),
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        let point = self.evaluate(t)?;
        let mut result = vec![point.position];
        if order >= 1 {
            result.push(point.derivative1);
        }
        for _ in 2..=order {
            result.push(Vector3::ZERO);
        }
        Ok(result)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        // Closed when the polyline's first and last vertices coincide
        // (typical for sketcher loops that wrap around).
        let first = self.vertices[0];
        let last = self.vertices[self.vertices.len() - 1];
        (first - last).magnitude() < consts::EPSILON
    }

    fn is_linear(&self, tolerance: Tolerance) -> bool {
        // Linear iff every interior vertex lies on the chord from the
        // first to the last vertex (within tolerance).
        let first = self.vertices[0];
        let last = self.vertices[self.vertices.len() - 1];
        let chord = last - first;
        let chord_len_sq = chord.magnitude_squared();
        if chord_len_sq < consts::EPSILON {
            // Degenerate; treat as linear iff every vertex coincides.
            return self
                .vertices
                .iter()
                .all(|v| (*v - first).magnitude() < tolerance.distance());
        }
        for v in &self.vertices[1..self.vertices.len() - 1] {
            let to_v = *v - first;
            let t = to_v.dot(&chord) / chord_len_sq;
            let projected = first + chord * t;
            if (*v - projected).magnitude() > tolerance.distance() {
                return false;
            }
        }
        true
    }

    fn is_planar(&self, tolerance: Tolerance) -> bool {
        // 2 or 3 points are trivially planar.
        if self.vertices.len() <= 3 {
            return true;
        }
        // Find a non-degenerate triangle from the first three distinct
        // points; that triangle defines the candidate plane.
        let p0 = self.vertices[0];
        let mut p1_idx = 1;
        while p1_idx < self.vertices.len()
            && (self.vertices[p1_idx] - p0).magnitude() < consts::EPSILON
        {
            p1_idx += 1;
        }
        if p1_idx >= self.vertices.len() {
            return true; // All points coincident.
        }
        let p1 = self.vertices[p1_idx];
        let mut normal = Vector3::ZERO;
        for i in (p1_idx + 1)..self.vertices.len() {
            let cand = (p1 - p0).cross(&(self.vertices[i] - p0));
            if cand.magnitude() > consts::EPSILON {
                normal = cand;
                break;
            }
        }
        if normal.magnitude() < consts::EPSILON {
            return true; // All collinear ⇒ planar (any plane through the line).
        }
        let normal = match normal.normalize() {
            Ok(n) => n,
            Err(_) => return true,
        };
        for v in &self.vertices {
            if (*v - p0).dot(&normal).abs() > tolerance.distance() {
                return false;
            }
        }
        true
    }

    fn get_plane(&self, tolerance: Tolerance) -> Option<crate::primitives::surface::Plane> {
        if !self.is_planar(tolerance) {
            return None;
        }
        // Fit a plane through the polyline via Newell's method (robust to
        // collinear runs in the way a single-triangle cross product is
        // not).
        let mut centroid = Vector3::ZERO;
        for v in &self.vertices {
            centroid = centroid + *v;
        }
        let inv_n = 1.0 / self.vertices.len() as f64;
        let centroid = centroid * inv_n;
        let mut nx = 0.0;
        let mut ny = 0.0;
        let mut nz = 0.0;
        for i in 0..self.vertices.len() {
            let curr = self.vertices[i];
            let next = self.vertices[(i + 1) % self.vertices.len()];
            nx += (curr.y - next.y) * (curr.z + next.z);
            ny += (curr.z - next.z) * (curr.x + next.x);
            nz += (curr.x - next.x) * (curr.y + next.y);
        }
        let raw = Vector3::new(nx, ny, nz);
        let normal = raw.normalize().ok()?;
        crate::primitives::surface::Plane::from_point_normal(centroid, normal).ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        let mut reversed = self.vertices.clone();
        reversed.reverse();
        Box::new(Polyline {
            vertices: reversed,
            range: self.range,
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        let vertices = self
            .vertices
            .iter()
            .map(|v| matrix.transform_point(v))
            .collect();
        Box::new(Polyline {
            vertices,
            range: self.range,
        })
    }

    fn arc_length_between(&self, t1: f64, t2: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let (a, b) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        let a = self.range.clamp(a);
        let b = self.range.clamp(b);
        let n = self.segment_count();
        let (a_idx, a_local) = self.locate(a);
        let (b_idx, b_local) = self.locate(b);
        let mut length = 0.0;
        if a_idx == b_idx {
            length += self.segment_length(a_idx) * (b_local - a_local);
        } else {
            length += self.segment_length(a_idx) * (1.0 - a_local);
            for i in (a_idx + 1)..b_idx {
                if i < n {
                    length += self.segment_length(i);
                }
            }
            length += self.segment_length(b_idx) * b_local;
        }
        Ok(length)
    }

    fn parameter_at_length(&self, length: f64, _tolerance: Tolerance) -> MathResult<f64> {
        let total = self.total_length();
        if total < consts::EPSILON {
            return Ok(0.0);
        }
        let target = length.clamp(0.0, total);
        let n = self.segment_count();
        let mut accumulated = 0.0;
        for i in 0..n {
            let seg_len = self.segment_length(i);
            if accumulated + seg_len >= target {
                let local = if seg_len < consts::EPSILON {
                    0.0
                } else {
                    (target - accumulated) / seg_len
                };
                return Ok((i as f64 + local) / n as f64);
            }
            accumulated += seg_len;
        }
        Ok(1.0)
    }

    fn closest_point(&self, point: &Point3, _tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        let n = self.segment_count();
        let mut best_dist_sq = f64::INFINITY;
        let mut best_t = 0.0;
        let mut best_point = self.vertices[0];
        for i in 0..n {
            let p0 = self.vertices[i];
            let p1 = self.vertices[i + 1];
            let dir = p1 - p0;
            let dir_mag_sq = dir.magnitude_squared();
            let local = if dir_mag_sq < consts::EPSILON {
                0.0
            } else {
                ((*point - p0).dot(&dir) / dir_mag_sq).clamp(0.0, 1.0)
            };
            let candidate = p0 + dir * local;
            let dist_sq = (*point - candidate).magnitude_squared();
            if dist_sq < best_dist_sq {
                best_dist_sq = dist_sq;
                best_t = (i as f64 + local) / n as f64;
                best_point = candidate;
            }
        }
        Ok((best_t, best_point))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        let n = self.segment_count();
        let mut hits = Vec::new();
        for i in 0..n {
            let p0 = self.vertices[i];
            let p1 = self.vertices[i + 1];
            let dir = p1 - p0;
            let dir_mag_sq = dir.magnitude_squared();
            let local = if dir_mag_sq < consts::EPSILON {
                0.0
            } else {
                ((*point - p0).dot(&dir) / dir_mag_sq).clamp(0.0, 1.0)
            };
            let candidate = p0 + dir * local;
            if (*point - candidate).magnitude() < tolerance.distance() {
                hits.push((i as f64 + local) / n as f64);
            }
        }
        hits
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        let t = self.range.clamp(t);
        let mid = self.point_at(t)?;
        let (idx, local) = self.locate(t);

        let mut first_verts = self.vertices[..=idx].to_vec();
        // If the split lands strictly inside a segment, the split point
        // becomes the closing vertex of the first half and the opening
        // vertex of the second half. If it lands exactly on a vertex,
        // avoid duplicating it.
        if local > consts::EPSILON {
            first_verts.push(mid);
        }
        let mut second_verts = Vec::with_capacity(self.vertices.len() - idx);
        if local < 1.0 - consts::EPSILON {
            second_verts.push(mid);
        }
        for v in &self.vertices[idx + 1..] {
            second_verts.push(*v);
        }

        // A 1-vertex tail can happen if the user splits exactly at the
        // last vertex; pad it to keep the constructor invariant.
        if first_verts.len() < 2 {
            first_verts.push(mid);
        }
        if second_verts.len() < 2 {
            second_verts.insert(0, mid);
        }

        let first = Polyline::new(first_verts)?;
        let second = Polyline::new(second_verts)?;
        Ok((Box::new(first), Box::new(second)))
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        let (a, b) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        let a = self.range.clamp(a);
        let b = self.range.clamp(b);
        let p_start = self.point_at(a)?;
        let p_end = self.point_at(b)?;
        let (a_idx, a_local) = self.locate(a);
        let (b_idx, b_local) = self.locate(b);

        let mut verts = Vec::new();
        verts.push(p_start);
        if a_idx == b_idx {
            // Single-segment subcurve.
        } else {
            // Include every interior vertex between the two segments.
            if a_local < 1.0 - consts::EPSILON {
                verts.push(self.vertices[a_idx + 1]);
            }
            for i in (a_idx + 1)..b_idx {
                verts.push(self.vertices[i + 1]);
            }
            if b_local > consts::EPSILON {
                verts.push(p_end);
            }
        }
        if verts.len() < 2 {
            verts.push(p_end);
        }
        let sub = Polyline::new(verts)?;
        Ok(Box::new(sub))
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        let (mine, theirs) = (self.parameter_range(), other.parameter_range());
        let (my_t, other_t) = if at_end {
            (mine.end, theirs.start)
        } else {
            (mine.start, theirs.end)
        };

        let my_point = match self.evaluate(my_t) {
            Ok(p) => p,
            Err(_) => return Continuity::Unknown,
        };
        let other_point = match other.evaluate(other_t) {
            Ok(p) => p,
            Err(_) => return Continuity::Unknown,
        };

        if my_point.position.distance(&other_point.position) > tolerance.distance() {
            return Continuity::G0;
        }

        let my_tangent = match my_point.tangent() {
            Ok(t) => t,
            Err(_) => return Continuity::G0,
        };
        let other_tangent = match other_point.tangent() {
            Ok(t) => t,
            Err(_) => return Continuity::G0,
        };
        if (my_tangent - other_tangent).magnitude() > tolerance.chord_threshold() {
            return Continuity::G0;
        }
        // Polylines have zero second-derivative within a segment, so
        // curvature continuity depends entirely on the other curve.
        if let Some(other_curvature) = other_point.curvature() {
            if other_curvature.abs() > tolerance.distance() {
                return Continuity::G1;
            }
        }
        Continuity::G2
    }

    fn to_nurbs(&self) -> NurbsCurve {
        // Degree-1 NURBS through every vertex. Knot vector for degree 1
        // with N+1 control points uses N+3 knots:
        // [0, 0, 1/N, 2/N, ..., (N-1)/N, 1, 1].
        let n = self.segment_count();
        let mut knots = Vec::with_capacity(n + 3);
        knots.push(0.0);
        knots.push(0.0);
        for i in 1..n {
            knots.push(i as f64 / n as f64);
        }
        knots.push(1.0);
        knots.push(1.0);
        NurbsCurve {
            degree: 1,
            control_points: self.vertices.clone(),
            weights: vec![1.0; self.vertices.len()],
            knots,
            range: self.range,
        }
    }

    fn type_name(&self) -> &'static str {
        "Polyline"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        let mut min = self.vertices[0];
        let mut max = min;
        for v in &self.vertices[1..] {
            min.x = min.x.min(v.x);
            min.y = min.y.min(v.y);
            min.z = min.z.min(v.z);
            max.x = max.x.max(v.x);
            max.y = max.y.max(v.y);
            max.z = max.z.max(v.z);
        }
        (min, max)
    }

    fn intersect_curve(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> MathResult<Vec<CurveIntersection>> {
        super::curve_meet::intersections(self, other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> MathResult<Vec<f64>> {
        super::curve_meet::with_plane(self, plane, tolerance)
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        match self.closest_point(point, tolerance) {
            Ok(hit) => vec![hit],
            Err(_) => vec![],
        }
    }

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        // Offset each vertex by the in-plane perpendicular at that
        // vertex. For an interior vertex the perpendicular is the
        // average of the two adjacent segment perpendiculars, scaled
        // so the offset matches `distance` (miter join).
        let n = self.segment_count();
        if n == 0 {
            return Err(MathError::InvalidParameter(
                "Cannot offset an empty polyline".to_string(),
            ));
        }
        let mut perps: Vec<Vector3> = Vec::with_capacity(n);
        for i in 0..n {
            let dir = (self.vertices[i + 1] - self.vertices[i]).normalize()?;
            perps.push(normal.cross(&dir).normalize()?);
        }
        let m = self.vertices.len();
        let mut offset_verts = Vec::with_capacity(m);
        for i in 0..m {
            let perp = if i == 0 {
                perps[0]
            } else if i == m - 1 {
                perps[n - 1]
            } else {
                // Miter: bisector of incoming and outgoing perpendiculars.
                let sum = perps[i - 1] + perps[i];
                match sum.normalize() {
                    Ok(b) => {
                        let cos_half = b.dot(&perps[i]);
                        if cos_half.abs() < consts::EPSILON {
                            perps[i]
                        } else {
                            b * (1.0 / cos_half)
                        }
                    }
                    Err(_) => perps[i],
                }
            };
            offset_verts.push(self.vertices[i] + perp * distance);
        }
        let offset = Polyline::new(offset_verts)?;
        Ok(Box::new(offset))
    }

    fn clone_box(&self) -> Box<dyn Curve> {
        Box::new(self.clone())
    }
}

// #[cfg(test)]
// mod tests {
//     use super::*;
//     use crate::math::tolerance::NORMAL_TOLERANCE;
//
//     #[test]
//     fn test_parameter_range() {
//         let range = ParameterRange::new(0.0, 2.0);
//         assert!(range.contains(1.0));
//         assert!(!range.contains(-1.0));
//         assert!(!range.contains(3.0));
//
//         assert_eq!(range.normalize(0.5), 0.25);
//         assert_eq!(range.denormalize(0.5), 1.0);
//     }
//
//     #[test]
//     fn test_line() {
//         let line = Line::new(
//             Point3::new(0.0, 0.0, 0.0),
//             Point3::new(1.0, 1.0, 0.0)
//         );
//
//         // Test evaluation
//         let mid = line.evaluate(0.5).unwrap();
//         assert_eq!(mid.position, Point3::new(0.5, 0.5, 0.0));
//
//         // Test length
//         assert!((line.length() - 2.0_f64.sqrt()).abs() < 1e-10);
//
//         // Test closest point
//         let (t, closest) = line.closest_point(
//             &Point3::new(0.5, 0.0, 0.0),
//             NORMAL_TOLERANCE
//         ).unwrap();
//         assert!((t - 0.25).abs() < 1e-10);
//         assert_eq!(closest, Point3::new(0.25, 0.25, 0.0));
//     }
//
//     #[test]
//     fn test_arc() {
//         let arc = Arc::new(
//             Point3::ZERO,
//             Vector3::Z,
//             1.0,
//             0.0,
//             consts::HALF_PI
//         ).unwrap();
//
//         // Test start point
//         let start = arc.point_at(0.0).unwrap();
//         assert!((start - Point3::new(1.0, 0.0, 0.0)).magnitude() < 1e-10);
//
//         // Test end point
//         let end = arc.point_at(1.0).unwrap();
//         assert!((end - Point3::new(0.0, 1.0, 0.0)).magnitude() < 1e-10);
//
//         // Test arc length
//         let length = arc.arc_length(NORMAL_TOLERANCE);
//         assert!((length - consts::HALF_PI).abs() < 1e-10);
//     }
//
//     #[test]
//     fn test_nurbs_line() {
//         // Create NURBS representation of a line
//         let nurbs = NurbsCurve::new(
//             1,
//             vec![Point3::new(0.0, 0.0, 0.0), Point3::new(1.0, 0.0, 0.0)],
//             vec![1.0, 1.0],
//             vec![0.0, 0.0, 1.0, 1.0]
//         ).unwrap();
//
//         // Test evaluation
//         let mid = nurbs.evaluate(0.5).unwrap();
//         assert!((mid.position - Point3::new(0.5, 0.0, 0.0)).magnitude() < 1e-10);
//
//         // Test derivative
//         assert!((mid.derivative1 - Vector3::new(1.0, 0.0, 0.0)).magnitude() < 1e-10);
//     }
//
//     #[test]
//     fn test_curve_reversal() {
//         let line = Line::new(
//             Point3::new(0.0, 0.0, 0.0),
//             Point3::new(1.0, 0.0, 0.0)
//         );
//
//         let reversed = line.reversed();
//         let start = reversed.point_at(0.0).unwrap();
//         let end = reversed.point_at(1.0).unwrap();
//
//         assert_eq!(start, Point3::new(1.0, 0.0, 0.0));
//         assert_eq!(end, Point3::new(0.0, 0.0, 0.0));
//     }
// }

#[cfg(test)]
mod fit_tests {
    use super::*;

    /// A point ON a closed rational curve projects onto itself, wherever it
    /// is -- next to the seam included, on a domain that is not `[0, 1]`. The
    /// blister dome's rim (an exact circle; STEP B-spline domains are not
    /// `[0, 1]`) did not take the T-junction where the section cut met it
    /// 0.039 from the seam, and the cap was never split (2026-12-10).
    ///
    /// Mutation: bisect over the whole domain when Newton fails (or start
    /// `project_point` at 0..1 with a sign-mixed Newton) -> a far point -> RED.
    #[test]
    fn a_point_on_a_closed_rational_curve_projects_onto_itself() {
        let circle = Circle::new(Point3::ORIGIN, Vector3::Z, 3.3)
            .expect("circle")
            .to_nurbs();
        // The same exact circle over the knot domain 2.5..6.5, as a STEP
        // file writes it: the domain is no longer 0..1.
        let knots: Vec<f64> = circle.knots.iter().map(|k| 2.5 + 4.0 * k).collect();
        let rim = NurbsCurve::new(
            circle.degree,
            circle.control_points.clone(),
            circle.weights.clone(),
            knots,
        )
        .expect("the circle over a long domain");
        assert!(
            (rim.parameter_range().start - 2.5).abs() < 1e-12
                && (rim.parameter_range().end - 6.5).abs() < 1e-12,
            "the fixture's domain must not be 0..1"
        );
        let range = rim.parameter_range();
        let seam = rim.point_at(range.start).expect("seam");
        let tol = Tolerance::from_distance(1e-10);
        for angle_off_seam in [0.012_f64, -0.012, 0.5, 2.0, -1.0] {
            // A point on the circle `angle_off_seam` radians from the seam.
            let a0 = seam.y.atan2(seam.x);
            let a = a0 + angle_off_seam;
            let p = Point3::new(3.3 * a.cos(), 3.3 * a.sin(), 0.0);
            let (_, q) = rim.closest_point(&p, tol).expect("closest");
            assert!(
                (q - p).magnitude() < 1e-8,
                "closest_point of a point {angle_off_seam} rad off the seam lands {:.3e} away",
                (q - p).magnitude()
            );
            let best = rim
                .project_point(&p, tol)
                .into_iter()
                .map(|(_, q)| (q - p).magnitude())
                .fold(f64::INFINITY, f64::min);
            assert!(
                best < 1e-8,
                "project_point of a point {angle_off_seam} rad off the seam lands {best:.3e} away"
            );
        }
    }

    /// The stretch `[lo, end]` of a curve whose domain is not `[0, 1]` starts
    /// at `lo`'s point. The subcurve kept the curve whole when the stretch ran
    /// to the end, then read `lo` as if that whole curve ran 0..1: on a STEP
    /// B-spline over 0..4, `[0.5, 4]` began at the point of 0.125.
    ///
    /// Mutation: map `lo` through `(lo - u_min) / (hi - u_min)` on the
    /// un-normalised curve again -> starts at (0.125, 0, 0) -> RED.
    #[test]
    fn a_subcurve_to_the_end_of_a_long_domain_starts_at_its_start() {
        let square = NurbsCurve::from_bspline(
            1,
            vec![
                Point3::new(0.0, 0.0, 0.0),
                Point3::new(1.0, 0.0, 0.0),
                Point3::new(1.0, 1.0, 0.0),
                Point3::new(0.0, 1.0, 0.0),
                Point3::new(0.0, 0.0, 0.0),
            ],
            vec![0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0],
        )
        .expect("square");
        let tail = square.subcurve(0.5, 4.0).expect("tail");
        let range = tail.parameter_range();
        let start = tail.point_at(range.start).expect("start");
        let end = tail.point_at(range.end).expect("end");
        assert!(
            (start - Point3::new(0.5, 0.0, 0.0)).magnitude() < 1e-12,
            "the tail starts at 0.5's point, not {start:?}"
        );
        assert!((end - Point3::new(0.0, 0.0, 0.0)).magnitude() < 1e-12);
    }

    /// A fit of points on a curve passes THROUGH the points. The fit used the
    /// points as its control points, so the curve cut inside them by about
    /// curvature x spacing^2 -- the cause of marched intersection edges lying
    /// 1e-6..1e-3 off the surfaces they were traced on (2026-12-10).
    #[test]
    fn a_fit_passes_through_every_point() {
        let pts: Vec<Point3> = (0..=40)
            .map(|i| {
                let a = 1.5 * i as f64 / 40.0;
                Point3::new(10.0 * a.cos(), 10.0 * a.sin(), 0.3 * i as f64)
            })
            .collect();
        let fit = NurbsCurve::fit_to_points(&pts, 3, 1e-6).expect("fit");
        for (i, p) in pts.iter().enumerate() {
            let (_, q) = fit.closest_point(p, Tolerance::default()).expect("foot");
            assert!(
                q.distance(p) < 1e-9,
                "point {i} is {:.3e} off the fit",
                q.distance(p)
            );
        }
        let ends = (
            fit.point_at(fit.range.start).expect("start"),
            fit.point_at(fit.range.end).expect("end"),
        );
        assert!(ends.0.distance(&pts[0]) < 1e-12 && ends.1.distance(&pts[40]) < 1e-12);
    }

    /// A marcher's boundary hit lands a hair from its first step: a chord of
    /// 9e-5 beside chords of 0.16 (the NURBS barrel cut by a box, 2026-12-10).
    /// Interpolating through such a pair multiplies the points' own 2e-8
    /// noise by the system's conditioning: the fit swung 1.6e-4 off the
    /// plane the points lie in, and the box face's on-plane test threw the
    /// cut's first quarter-millimetre away. A point that close to its
    /// neighbour carries no shape; the fit must stay on the points' curve.
    ///
    /// Mutation: interpolate through every point again -> the swing -> RED.
    #[test]
    fn a_fit_through_a_near_duplicate_point_stays_on_the_curve() {
        let on_arc = |a: f64, noise: f64| Point3::new(10.0 * a.cos(), 10.0 * a.sin(), noise);
        let mut pts = vec![on_arc(0.0, 2e-8), on_arc(9e-6, -2e-8)];
        pts.extend((1..=30).map(|i| {
            let noise = if i % 2 == 0 { 2e-8 } else { -2e-8 };
            on_arc(0.016 * i as f64, noise)
        }));
        let fit = NurbsCurve::fit_to_points(&pts, 3, 1e-6).expect("fit");
        let range = fit.range;
        let mut worst: f64 = 0.0;
        for k in 0..=600 {
            let t = range.start + (range.end - range.start) * k as f64 / 600.0;
            let q = fit.point_at(t).expect("point");
            let off_plane = q.z.abs();
            let off_circle = ((q.x * q.x + q.y * q.y).sqrt() - 10.0).abs();
            worst = worst.max(off_plane).max(off_circle);
        }
        assert!(worst < 1e-6, "the fit leaves the arc by {worst:.3e}");
        let start = fit.point_at(range.start).expect("start");
        let end = fit.point_at(range.end).expect("end");
        assert!(
            start.distance(&pts[0]) < 1e-12,
            "the fit starts at the first point"
        );
        assert!(
            end.distance(&pts[pts.len() - 1]) < 1e-12,
            "and ends at the last"
        );
    }
}
