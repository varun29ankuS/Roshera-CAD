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

use crate::math::{
    consts, BBox, MathError, MathResult, Matrix4, Point3, Point4, Tolerance, Vector3,
};
use std::fmt;

/// Bezier curve segment for clipping algorithms
#[derive(Debug, Clone)]
struct BezierSegment {
    degree: usize,
    control_points: Vec<Point4>, // Homogeneous coordinates for rational curves
}

/// Distance curve between two Bezier segments
#[derive(Debug, Clone)]
struct DistanceCurve {
    coefficients: Vec<f64>,
    degree1: usize,
    degree2: usize,
}

/// Convex hull for Bezier clipping
#[derive(Debug, Clone)]
struct ConvexHull {
    vertices: Vec<Point3>,
}

/// Polynomial representation for root finding
#[derive(Debug, Clone)]
struct Polynomial {
    coefficients: Vec<f64>, // a_n*x^n + ... + a_1*x + a_0
}

impl BezierSegment {
    /// Dehomogenize control point at index i
    fn dehomogenize_point(&self, i: usize) -> Option<Point3> {
        if i >= self.control_points.len() {
            return None;
        }

        let p = &self.control_points[i];
        if p.w.abs() < 1e-10 {
            return None; // Point at infinity
        }

        Some(Point3::new(p.x / p.w, p.y / p.w, p.z / p.w))
    }

    /// Compute convex hull of control points
    fn compute_convex_hull(&self) -> Option<ConvexHull> {
        let mut points = Vec::new();
        for i in 0..self.control_points.len() {
            if let Some(p) = self.dehomogenize_point(i) {
                points.push(p);
            }
        }

        if points.len() < 3 {
            return None;
        }

        // Simple convex hull computation using Graham scan
        let hull_vertices = self.graham_scan(&points);
        Some(ConvexHull {
            vertices: hull_vertices,
        })
    }

    /// Graham scan algorithm for 2D convex hull (project to plane first)
    fn graham_scan(&self, points: &[Point3]) -> Vec<Point3> {
        if points.len() < 3 {
            return points.to_vec();
        }

        // Find the bottom-most point (or left most in case of tie)
        let mut bottom_idx = 0;
        for i in 1..points.len() {
            if points[i].y < points[bottom_idx].y
                || (points[i].y == points[bottom_idx].y && points[i].x < points[bottom_idx].x)
            {
                bottom_idx = i;
            }
        }

        let bottom = points[bottom_idx];
        let mut sorted_points = points.to_vec();
        sorted_points.swap(0, bottom_idx);

        // Sort points by polar angle with respect to bottom point
        sorted_points[1..].sort_by(|a, b| {
            let cross = (a.x - bottom.x) * (b.y - bottom.y) - (a.y - bottom.y) * (b.x - bottom.x);
            cross.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });

        // Build convex hull
        let mut hull: Vec<Point3> = Vec::new();
        for point in sorted_points {
            // Remove points that make clockwise turn
            while hull.len() > 1 {
                let p1 = hull[hull.len() - 2];
                let p2 = hull[hull.len() - 1];
                let cross = (p2.x - p1.x) * (point.y - p1.y) - (p2.y - p1.y) * (point.x - p1.x);
                if cross <= 0.0 {
                    hull.pop();
                } else {
                    break;
                }
            }
            hull.push(point);
        }

        hull
    }
}

impl ConvexHull {
    /// Get parameter bounds for the hull
    fn parameter_bounds(&self) -> (f64, f64) {
        if self.vertices.is_empty() {
            return (0.0, 1.0);
        }

        let mut min_t = f64::INFINITY;
        let mut max_t = f64::NEG_INFINITY;

        // Project vertices onto parameter axis (simplified)
        for vertex in &self.vertices {
            let t = vertex.x; // Assuming parameter corresponds to x-coordinate
            min_t = min_t.min(t);
            max_t = max_t.max(t);
        }

        (min_t.max(0.0), max_t.min(1.0))
    }
}

impl DistanceCurve {
    /// Convert to polynomial for root finding
    fn to_polynomial(&self) -> Polynomial {
        // Convert distance curve to polynomial representation
        // This is a simplified version - full implementation would use tensor products
        let mut coeffs = Vec::new();

        // Use Bernstein basis to construct polynomial
        let total_degree = self.degree1 + self.degree2;
        coeffs.resize(total_degree + 1, 0.0);

        let coeffs_len = coeffs.len();
        for (i, &coeff) in self.coefficients.iter().enumerate() {
            coeffs[i % coeffs_len] += coeff;
        }

        Polynomial {
            coefficients: coeffs,
        }
    }
}

impl Polynomial {
    /// Evaluate polynomial at parameter t
    fn evaluate(&self, t: f64) -> f64 {
        let mut result = 0.0;
        let mut t_power = 1.0;

        for &coeff in &self.coefficients {
            result += coeff * t_power;
            t_power *= t;
        }

        result
    }

    /// Compute derivative polynomial
    fn derivative(&self) -> Polynomial {
        if self.coefficients.len() <= 1 {
            return Polynomial {
                coefficients: vec![0.0],
            };
        }

        let mut deriv_coeffs = Vec::with_capacity(self.coefficients.len() - 1);
        for i in 1..self.coefficients.len() {
            deriv_coeffs.push(self.coefficients[i] * i as f64);
        }

        Polynomial {
            coefficients: deriv_coeffs,
        }
    }
}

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
    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection>;

    /// Intersect with plane
    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64>;

    /// Project point onto curve (may have multiple solutions)
    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)>;

    /// Offset curve by distance (2D curves in their plane)
    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>>;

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
            range: ParameterRange::new(0.0, t),
        });

        let second = Box::new(Line {
            start: mid_point,
            end: self.end,
            range: ParameterRange::new(t, 1.0),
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
        let my_t = if at_end { 1.0 } else { 0.0 };
        let other_t = if at_end { 0.0 } else { 1.0 };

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

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // Check if the other curve is also a line
        if let Some(other_line) = other.as_any().downcast_ref::<Line>() {
            // Line-line intersection
            let p1 = &self.start;
            let p2 = &self.end;
            let p3 = &other_line.start;
            let p4 = &other_line.end;

            let d1 = *p2 - *p1;
            let d2 = *p4 - *p3;
            let d3 = *p3 - *p1;

            let cross_d1_d2 = d1.cross(&d2);
            let denom = cross_d1_d2.magnitude_squared();

            if denom < tolerance.distance() * tolerance.distance() {
                // Lines are parallel or coincident
                return vec![];
            }

            let t1 = d3.cross(&d2).dot(&cross_d1_d2) / denom;
            let t2 = d3.cross(&d1).dot(&cross_d1_d2) / denom;

            if (0.0..=1.0).contains(&t1) && (0.0..=1.0).contains(&t2) {
                let point = *p1 + d1 * t1;
                return vec![CurveIntersection {
                    t1,
                    t2,
                    point,
                    intersection_type: IntersectionType::Transverse,
                }];
            }
        }

        // Check if the other curve is an arc
        if let Some(arc) = other.as_any().downcast_ref::<Arc>() {
            // Line-arc intersection
            let line_dir = self.direction();
            let line_to_center = arc.center - self.start;

            // Project line onto arc plane
            let plane_normal = arc.normal;
            let line_in_plane = line_dir - plane_normal * line_dir.dot(&plane_normal);

            if line_in_plane.magnitude() < tolerance.distance() {
                // Line is perpendicular to arc plane
                return vec![];
            }

            // Solve quadratic for intersection
            let a = line_in_plane.magnitude_squared();
            let b = 2.0 * line_to_center.dot(&line_in_plane);
            let c = line_to_center.magnitude_squared() - arc.radius * arc.radius;

            let discriminant = b * b - 4.0 * a * c;
            if discriminant < 0.0 {
                return vec![];
            }

            let mut intersections = vec![];
            let sqrt_disc = discriminant.sqrt();
            let t1 = (-b - sqrt_disc) / (2.0 * a);
            let t2 = (-b + sqrt_disc) / (2.0 * a);

            for t in [t1, t2] {
                if (0.0..=1.0).contains(&t) {
                    let point = self.start + line_dir * t;
                    // Check if point is on arc
                    let to_point = point - arc.center;
                    if let Ok(angle) = arc.x_axis.angle(&to_point) {
                        if angle >= 0.0 && angle <= arc.sweep_angle {
                            let arc_t = angle / arc.sweep_angle;
                            intersections.push(CurveIntersection {
                                t1: t,
                                t2: arc_t,
                                point,
                                intersection_type: IntersectionType::Transverse,
                            });
                        }
                    }
                }
            }

            return intersections;
        }

        // For other curve types, use sampling-based approach
        let num_samples = 100;
        let mut intersections = vec![];

        for i in 0..num_samples {
            let t = i as f64 / (num_samples - 1) as f64;
            if let Ok(point) = other.evaluate(t) {
                // Check if point is on this line
                let to_point = point.position - self.start;
                let line_dir = self.direction();
                let proj_length = to_point.dot(&line_dir);

                if proj_length >= 0.0 && proj_length <= line_dir.magnitude() {
                    let proj_point =
                        self.start + line_dir.normalize().unwrap_or(Vector3::X) * proj_length;
                    let distance = (point.position - proj_point).magnitude();

                    if distance < tolerance.distance() {
                        let t1 = proj_length / line_dir.magnitude();
                        intersections.push(CurveIntersection {
                            t1,
                            t2: t,
                            point: proj_point,
                            intersection_type: IntersectionType::Transverse,
                        });
                    }
                }
            }
        }

        intersections
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        let dir = self.direction();
        let plane_normal = plane.normal;
        // For unit `dir` and unit `plane_normal`, denom = cos θ.
        // Line parallel to plane ⇔ dir ⊥ normal ⇔ |cos θ| ≈ 0.
        let denom = dir.dot(&plane_normal);

        if denom.abs() < tolerance.parallel_threshold() {
            // Line is parallel to plane
            return vec![];
        }

        // For plane equation ax + by + cz + d = 0
        let d = -plane_normal.dot(&plane.origin);
        let t = (-d - self.start.dot(&plane_normal)) / denom;

        if (0.0..=1.0).contains(&t) {
            vec![t]
        } else {
            vec![]
        }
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
        Box::new(Arc {
            center: self.center,
            normal: -self.normal, // Flip normal to maintain orientation
            x_axis: self.x_axis,  // Keep the same x_axis
            radius: self.radius,
            start_angle: self.start_angle + self.sweep_angle,
            sweep_angle: -self.sweep_angle,
            range: self.range,
        })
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
        // Project point onto arc plane
        let to_point = *point - self.center;
        let height = to_point.dot(&self.normal);
        let projected = *point - self.normal * height;

        // Find angle to projected point
        let to_projected = projected - self.center;
        let y_axis = self.y_axis();

        let x = to_projected.dot(&self.x_axis);
        let y = to_projected.dot(&y_axis);
        let angle = y.atan2(x);

        // Map angle to parameter range. The angular offset must be
        // wrapped INTO the sweep's own direction: a negative-sweep arc
        // (start_angle sweeping clockwise, e.g. the fillet cap arcs)
        // covers angles in [start + sweep, start], so the offset is
        // normalised into (−2π, 0] there. The historical unconditional
        // wrap into [0, 2π] divided a positive offset by the negative
        // sweep, went negative, and clamped EVERY projection onto a
        // negative-sweep arc to t = 0 (the arc's start point) — the
        // defect that broke rail∩arc acceptance in the #70
        // chamfer-crosses-fillet planner.
        let mut param_angle = angle - self.start_angle;
        if self.sweep_angle >= 0.0 {
            while param_angle < 0.0 {
                param_angle += consts::TWO_PI;
            }
            while param_angle > consts::TWO_PI {
                param_angle -= consts::TWO_PI;
            }
        } else {
            while param_angle > 0.0 {
                param_angle -= consts::TWO_PI;
            }
            while param_angle < -consts::TWO_PI {
                param_angle += consts::TWO_PI;
            }
        }

        let t = (param_angle / self.sweep_angle).clamp(0.0, 1.0);
        let closest = self.point_at(t)?;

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
        let my_t = if at_end { 1.0 } else { 0.0 };
        let other_t = if at_end { 0.0 } else { 1.0 };

        let my_point = match self.evaluate(my_t) {
            Ok(p) => p,
            Err(_) => return Continuity::G0,
        };
        let other_point = match other.evaluate(other_t) {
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

    fn to_nurbs(&self) -> NurbsCurve {
        // Convert circular arc to NURBS
        // This is a standard conversion using rational quadratic segments

        // Number of segments based on sweep angle - one per 90 degrees
        let n_segments = ((self.sweep_angle.abs() / consts::HALF_PI).ceil() as usize).max(1);
        let segment_angle = self.sweep_angle / n_segments as f64;
        let w = (segment_angle / 2.0).cos();

        let mut control_points = Vec::new();
        let mut weights = Vec::new();
        let y_axis = self.y_axis();

        for i in 0..=2 * n_segments {
            let angle = self.start_angle + (i as f64 * segment_angle / 2.0);
            let (sin_a, cos_a) = angle.sin_cos();

            // Segment-boundary control points (even i) sit on the circle with
            // weight 1; the per-segment middle control point (odd i) is the
            // intersection of the endpoint tangents — along the segment
            // bisector at radius / cos(Δ/2) — with weight cos(Δ/2). Placing
            // the middle point *on* the circle (the previous behaviour) is not
            // exact: it pulls the rational curve inward by the factor
            // 2·cos(Δ/2)/(1+cos(Δ/2)) at each segment midpoint (≈17 % for a
            // 90° segment). `w ≥ cos(π/4) > 0` because every segment spans at
            // most 90°, so the division is always safe.
            let r_i = if i % 2 == 0 {
                self.radius
            } else {
                self.radius / w
            };
            let local_pos = self.x_axis * (r_i * cos_a) + y_axis * (r_i * sin_a);
            control_points.push(self.center + local_pos);

            // Weights: 1 for end points, w for mid points
            weights.push(if i % 2 == 0 { 1.0 } else { w });
        }

        // Create knot vector
        let mut knots = vec![0.0, 0.0, 0.0]; // degree 2
        for i in 1..n_segments {
            let knot = i as f64 / n_segments as f64;
            knots.push(knot);
            knots.push(knot);
        }
        knots.extend(&[1.0, 1.0, 1.0]);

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
        // Calculate bounding box for arc
        let mut points = Vec::new();

        // Add start and end points
        if let Ok(p) = self.point_at(0.0) {
            points.push(p);
        }
        if let Ok(p) = self.point_at(1.0) {
            points.push(p);
        }

        // Check if arc passes through axis extrema
        let y_axis = self.y_axis();

        // Check X axis crossings (angle = 0, π)
        for k in 0..=3 {
            let angle = k as f64 * consts::HALF_PI;
            if self.contains_angle(angle) {
                let (sin_a, cos_a) = angle.sin_cos();
                let local_pos =
                    self.x_axis * (self.radius * cos_a) + y_axis * (self.radius * sin_a);
                points.push(self.center + local_pos);
            }
        }

        let mut min = points[0];
        let mut max = points[0];

        for p in points.iter().skip(1) {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            min.z = min.z.min(p.z);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
            max.z = max.z.max(p.z);
        }

        (min, max)
    }

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // Check if the other curve is a line
        if let Some(line) = other.as_any().downcast_ref::<Line>() {
            // Arc-line intersection
            return self.intersect_line(line, tolerance);
        }

        // Check if the other curve is another arc
        if let Some(other_arc) = other.as_any().downcast_ref::<Arc>() {
            // Arc-arc intersection
            return self.intersect_arc(other_arc, tolerance);
        }

        // For other curve types, use sampling approach
        let mut intersections = Vec::new();
        const NUM_SAMPLES: usize = 100;

        for i in 0..NUM_SAMPLES {
            let t1 = i as f64 / (NUM_SAMPLES - 1) as f64;
            if let Ok(p1) = self.evaluate(t1) {
                // Find closest point on other curve
                if let Ok((t2, p2)) = other.closest_point(&p1.position, tolerance) {
                    let distance = (p1.position - p2).magnitude();
                    if distance < tolerance.distance() {
                        intersections.push(CurveIntersection {
                            t1,
                            t2,
                            point: (p1.position + p2) * 0.5,
                            intersection_type: IntersectionType::Transverse,
                        });
                    }
                }
            }
        }

        // Remove duplicate intersections
        self.deduplicate_intersections(&mut intersections, tolerance);
        intersections
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        // Arc-plane intersection
        let mut parameters = Vec::new();

        // Check if arc plane is parallel to intersection plane: unit normals
        // → |n_a · n_b| = |cos θ|; parallel ⇔ |cos θ| ≈ 1.
        let dot = self.normal.dot(&plane.normal);
        if dot.abs() > 1.0 - tolerance.aligned_threshold() {
            // Planes are nearly parallel
            return vec![];
        }

        // Find intersection line of two planes
        let line_dir = match self.normal.cross(&plane.normal).normalize() {
            Ok(dir) => dir,
            Err(_) => return vec![], // Circles are parallel
        };

        // Project center onto intersection line
        let dist_to_plane = plane.normal.dot(&(self.center - plane.origin));

        if dist_to_plane.abs() > self.radius + tolerance.distance() {
            return vec![];
        }

        // Calculate intersection points
        let chord_half_length = (self.radius * self.radius - dist_to_plane * dist_to_plane).sqrt();
        let center_on_line = self.center - plane.normal * dist_to_plane;

        // Two intersection points on the circle
        let point1 = center_on_line + line_dir * chord_half_length;
        let point2 = center_on_line - line_dir * chord_half_length;

        // Convert back to parameters by projecting onto arc
        for point in [point1, point2] {
            if let Some(t) = self.point_to_parameter(&point, tolerance) {
                parameters.push(t);
            }
        }

        parameters
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        match self.closest_point(point, tolerance) {
            Ok(result) => vec![result],
            Err(_) => vec![],
        }
    }

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        // Offset arc remains an arc with different radius
        let new_radius = if normal.dot(&self.normal) > 0.0 {
            self.radius + distance
        } else {
            self.radius - distance
        };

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

impl Arc {
    /// Check if arc contains the given angle
    fn contains_angle(&self, angle: f64) -> bool {
        let mut param_angle = angle - self.start_angle;
        while param_angle < 0.0 {
            param_angle += consts::TWO_PI;
        }
        while param_angle > consts::TWO_PI {
            param_angle -= consts::TWO_PI;
        }

        param_angle <= self.sweep_angle.abs()
    }

    /// Arc-Line intersection helper
    fn intersect_line(&self, line: &Line, tolerance: Tolerance) -> Vec<CurveIntersection> {
        let mut intersections = Vec::new();

        // Transform line to arc's local coordinate system
        let line_start = line.start - self.center;
        let line_end = line.end - self.center;
        let line_dir = line_end - line_start;

        // Project onto arc plane
        let start_in_plane = line_start - self.normal * line_start.dot(&self.normal);
        let dir_in_plane = line_dir - self.normal * line_dir.dot(&self.normal);

        if dir_in_plane.magnitude() < tolerance.distance() {
            // Line is perpendicular to arc plane
            return intersections;
        }

        // Solve for intersection with circle
        let a = dir_in_plane.magnitude_squared();
        let b = 2.0 * start_in_plane.dot(&dir_in_plane);
        let c = start_in_plane.magnitude_squared() - self.radius * self.radius;

        let discriminant = b * b - 4.0 * a * c;
        if discriminant < 0.0 {
            return intersections;
        }

        let sqrt_disc = discriminant.sqrt();
        let t_values = [(-b - sqrt_disc) / (2.0 * a), (-b + sqrt_disc) / (2.0 * a)];

        for t_line in t_values {
            if (0.0..=1.0).contains(&t_line) {
                let point_on_circle = start_in_plane + dir_in_plane * t_line;

                // Check if point is within arc's angle range
                if let Ok(angle) = self.x_axis.angle(&point_on_circle) {
                    let normalized_angle = if angle < 0.0 {
                        angle + consts::TWO_PI
                    } else {
                        angle
                    };

                    if normalized_angle >= self.start_angle
                        && normalized_angle <= self.start_angle + self.sweep_angle
                    {
                        let t_arc = (normalized_angle - self.start_angle) / self.sweep_angle;
                        let world_point = self.center + point_on_circle;

                        intersections.push(CurveIntersection {
                            t1: t_arc,
                            t2: t_line,
                            point: world_point,
                            intersection_type: IntersectionType::Transverse,
                        });
                    }
                }
            }
        }

        intersections
    }

    /// Arc-Arc intersection helper
    fn intersect_arc(&self, other: &Arc, tolerance: Tolerance) -> Vec<CurveIntersection> {
        let mut intersections = Vec::new();

        // Check if arcs are coplanar: unit normals → |n_a · n_b| = |cos θ|;
        // coplanar ⇔ |cos θ| ≈ 1.
        let normal_dot = self.normal.dot(&other.normal).abs();
        if (1.0 - normal_dot) > tolerance.aligned_threshold() {
            // Non-coplanar arcs - use general 3D arc-arc intersection
            return self.intersect_arc_3d(other, tolerance);
        }

        // Coplanar arcs
        let center_dist = (other.center - self.center).magnitude();
        let radius_sum = self.radius + other.radius;
        let radius_diff = (self.radius - other.radius).abs();

        if center_dist > radius_sum + tolerance.distance()
            || center_dist < radius_diff - tolerance.distance()
        {
            // No intersection
            return intersections;
        }

        if center_dist < tolerance.distance() {
            // Concentric arcs
            if (self.radius - other.radius).abs() < tolerance.distance() {
                // Same circle - check for overlap
                return self.intersect_overlapping_arcs(other, tolerance);
            }
            return intersections;
        }

        // Two intersection points
        let a = (self.radius * self.radius - other.radius * other.radius
            + center_dist * center_dist)
            / (2.0 * center_dist);
        let h = (self.radius * self.radius - a * a).sqrt();

        let center_dir = match (other.center - self.center).normalize() {
            Ok(dir) => dir,
            Err(_) => return vec![], // Circles are concentric
        };
        let mid_point = self.center + center_dir * a;

        // Perpendicular direction in the plane
        let perp = match self.normal.cross(&center_dir).normalize() {
            Ok(p) => p,
            Err(_) => return vec![], // Degenerate case
        };

        let points = [mid_point + perp * h, mid_point - perp * h];

        for point in &points {
            // Check if point is on both arcs
            if let Some(t1) = self.point_to_parameter(point, tolerance) {
                if let Some(t2) = other.point_to_parameter(point, tolerance) {
                    intersections.push(CurveIntersection {
                        t1,
                        t2,
                        point: *point,
                        intersection_type: IntersectionType::Transverse,
                    });
                }
            }
        }

        intersections
    }

    /// 3D Arc-Arc intersection helper
    fn intersect_arc_3d(&self, other: &Arc, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // 3D arc-arc intersection using iterative closest point approach
        let mut intersections = Vec::new();
        const NUM_ITERATIONS: usize = 20;

        // Initial guess points
        let init_points = [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)];

        for (t1_init, t2_init) in &init_points {
            let mut t1 = *t1_init;
            let mut t2 = *t2_init;

            for _ in 0..NUM_ITERATIONS {
                let p1 = match self.evaluate(t1) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                let p2 = match other.evaluate(t2) {
                    Ok(p) => p,
                    Err(_) => continue,
                };

                let distance = (p1.position - p2.position).magnitude();
                if distance < tolerance.distance() {
                    // Found intersection
                    intersections.push(CurveIntersection {
                        t1,
                        t2,
                        point: (p1.position + p2.position) * 0.5,
                        intersection_type: IntersectionType::Transverse,
                    });
                    break;
                }

                // Newton-Raphson step
                let (new_t1, _) = self
                    .closest_point(&p2.position, tolerance)
                    .unwrap_or((t1, p1.position));
                let (new_t2, _) = other
                    .closest_point(&p1.position, tolerance)
                    .unwrap_or((t2, p2.position));

                let dt1 = new_t1 - t1;
                let dt2 = new_t2 - t2;

                if dt1.abs() < 1e-10 && dt2.abs() < 1e-10 {
                    break; // Converged but no intersection
                }

                t1 = new_t1.clamp(0.0, 1.0);
                t2 = new_t2.clamp(0.0, 1.0);
            }
        }

        self.deduplicate_intersections(&mut intersections, tolerance);
        intersections
    }

    /// Handle overlapping coplanar arcs
    fn intersect_overlapping_arcs(
        &self,
        other: &Arc,
        tolerance: Tolerance,
    ) -> Vec<CurveIntersection> {
        // Handle overlapping coplanar arcs
        let mut intersections = Vec::new();

        // Convert angles to common reference
        let angle1_start = self.start_angle;
        let angle1_end = self.start_angle + self.sweep_angle;

        let to_other = other.center - self.center;
        let angle_offset = if to_other.magnitude() > tolerance.distance() {
            self.x_axis.angle(&to_other).unwrap_or(0.0)
        } else {
            0.0
        };

        let angle2_start = other.start_angle + angle_offset;
        let angle2_end = angle2_start + other.sweep_angle;

        // Find overlap region
        let overlap_start = angle1_start.max(angle2_start);
        let overlap_end = angle1_end.min(angle2_end);

        if overlap_start < overlap_end {
            // Create intersection at overlap endpoints
            for angle in &[overlap_start, overlap_end] {
                let t1 = (angle - angle1_start) / self.sweep_angle;
                let t2 = (angle - angle2_start) / other.sweep_angle;

                if (0.0..=1.0).contains(&t1) && (0.0..=1.0).contains(&t2) {
                    let point = match self.evaluate(t1) {
                        Ok(p) => p.position,
                        Err(_) => continue,
                    };
                    intersections.push(CurveIntersection {
                        t1,
                        t2,
                        point,
                        intersection_type: IntersectionType::Transverse,
                    });
                }
            }
        }

        intersections
    }

    /// Convert point to parameter
    fn point_to_parameter(&self, point: &Point3, tolerance: Tolerance) -> Option<f64> {
        let to_point = *point - self.center;
        let distance = to_point.magnitude();

        if (distance - self.radius).abs() > tolerance.distance() {
            return None;
        }

        // Project onto arc plane
        let projected = to_point - self.normal * to_point.dot(&self.normal);
        let angle = self.x_axis.angle(&projected).unwrap_or(0.0);
        let normalized_angle = if angle < 0.0 {
            angle + consts::TWO_PI
        } else {
            angle
        };

        if normalized_angle >= self.start_angle
            && normalized_angle <= self.start_angle + self.sweep_angle
        {
            Some((normalized_angle - self.start_angle) / self.sweep_angle)
        } else {
            None
        }
    }

    /// Remove duplicate intersections
    fn deduplicate_intersections(
        &self,
        intersections: &mut Vec<CurveIntersection>,
        tolerance: Tolerance,
    ) {
        let mut i = 0;
        while i < intersections.len() {
            let mut j = i + 1;
            while j < intersections.len() {
                if (intersections[i].point - intersections[j].point).magnitude()
                    < tolerance.distance()
                {
                    intersections.remove(j);
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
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

    /// Build a transient `math::nurbs::NurbsCurve` from this curve's fields.
    ///
    /// Used by the thin adapter layer: the math-layer NURBS owns the
    /// authoritative numerical algorithms (split, subcurve, arc length,
    /// closest-point) and the primitives layer delegates to it. Each call
    /// clones the field vectors — the adapter is stateless.
    fn to_math_curve(&self) -> MathResult<crate::math::nurbs::NurbsCurve> {
        crate::math::nurbs::NurbsCurve::new(
            self.control_points.clone(),
            self.weights.clone(),
            self.knots.clone(),
            self.degree,
        )
        .map_err(|e| MathError::InvalidParameter(e.to_string()))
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
        // Delegate to math-layer rational-NURBS evaluator (Piegl-Tiller A4.2
        // with quotient rule extended to the 3rd derivative). The primitives
        // layer is a pure adapter — `to_math_curve` clones field vectors to
        // build a transient math-layer curve, then wraps the resulting
        // `NurbsPoint` back into the `CurvePoint` contract expected by the
        // `Curve` trait.
        let t = self.range.clamp(t);
        let m = self.to_math_curve()?;
        let p = m.evaluate_derivatives(t, 3);
        Ok(CurvePoint {
            position: p.point,
            derivative1: p.derivative1.unwrap_or(Vector3::ZERO),
            derivative2: p.derivative2,
            derivative3: p.derivative3,
        })
    }

    fn evaluate_derivatives(&self, t: f64, order: usize) -> MathResult<Vec<Vector3>> {
        // Directly delegate to the math-layer evaluator and fan the
        // resulting `NurbsPoint` out into the caller's flat
        // `Vec<Vector3>` shape. This avoids round-tripping through the
        // `CurvePoint` packed-derivative struct that `Self::evaluate`
        // builds and lets the math layer skip computing derivatives the
        // caller did not request (`order` ≤ 2 saves a third-derivative
        // pass; `order == 0` saves all of them).
        let t = self.range.clamp(t);
        let m = self.to_math_curve()?;
        let p = m.evaluate_derivatives(t, order.min(3));

        let mut result = Vec::with_capacity(order + 1);
        result.push(p.point);
        if order >= 1 {
            result.push(p.derivative1.unwrap_or(Vector3::ZERO));
        }
        if order >= 2 {
            result.push(p.derivative2.unwrap_or(Vector3::ZERO));
        }
        if order >= 3 {
            result.push(p.derivative3.unwrap_or(Vector3::ZERO));
        }
        while result.len() <= order {
            result.push(Vector3::ZERO);
        }

        Ok(result)
    }

    fn parameter_range(&self) -> ParameterRange {
        self.range
    }

    fn is_closed(&self) -> bool {
        let tol = Tolerance::from_distance(1e-10);
        match (self.control_points.first(), self.control_points.last()) {
            (Some(first), Some(last)) => first.distance_squared(last) < tol.distance_squared(),
            _ => false,
        }
    }

    fn is_linear(&self, tolerance: Tolerance) -> bool {
        // Delegate to math-layer collinearity test (identical algorithm,
        // single source of truth for the convex-hull linearity check).
        match self.to_math_curve() {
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
        // Delegate to math-layer adaptive Simpson integrator with
        // Richardson extrapolation. ParameterRange clamping matches the
        // math layer's own bounds clamp, so pre-clamp is redundant but
        // kept for input-validation clarity.
        let t1 = self.range.clamp(t1);
        let t2 = self.range.clamp(t2);
        Ok(self
            .to_math_curve()?
            .arc_length_between(t1, t2, tolerance.distance()))
    }

    fn parameter_at_length(&self, target_length: f64, tolerance: Tolerance) -> MathResult<f64> {
        // Delegate to math-layer arc-length inversion. The math layer
        // clamps to `[u_min, u_max]` (the curve's natural knot domain),
        // which matches `self.range` for our adapter and correctly handles
        // non-[0,1] knot vectors — the previous primitives-layer
        // implementation hard-clamped to [0,1] which was wrong for
        // arbitrary parameter domains.
        Ok(self
            .to_math_curve()?
            .parameter_at_length(target_length, tolerance.distance()))
    }

    fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        // Delegate to math-layer closest-point solver: 20-sample coarse
        // search + bounded Newton-Raphson on f(u) = (C(u) - P) · C'(u).
        Ok(self
            .to_math_curve()?
            .closest_point(point, tolerance.distance()))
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
        let my_t = if at_end { 1.0 } else { 0.0 };
        let other_t = if at_end { 0.0 } else { 1.0 };

        let my_point = match self.evaluate(my_t) {
            Ok(p) => p,
            Err(_) => return Continuity::G0,
        };
        let other_point = match other.evaluate(other_t) {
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

        // Check G3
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

    fn to_nurbs(&self) -> NurbsCurve {
        self.clone()
    }

    fn type_name(&self) -> &'static str {
        "NURBS"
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
        match self.to_math_curve() {
            Ok(m) => m.bounding_box(),
            Err(_) => (Point3::ZERO, Point3::ZERO),
        }
    }

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // Check for specific curve types first for optimized intersections.
        // NURBS×NURBS goes through the general recursive bounding-box
        // subdivision intersector: the former Bézier-clipping path formed its
        // squared-distance polynomial incorrectly (see the retired
        // `to_polynomial`) and silently returned no intersections even for
        // curves that obviously cross.
        if other.as_any().downcast_ref::<NurbsCurve>().is_some() {
            return self.intersect_curve_adaptive(other, tolerance);
        }

        if let Some(line) = other.as_any().downcast_ref::<Line>() {
            return self.intersect_nurbs_line(line, tolerance);
        }

        if let Some(arc) = other.as_any().downcast_ref::<Arc>() {
            return self.intersect_nurbs_arc(arc, tolerance);
        }

        // For other curve types, use adaptive subdivision with Bezier clipping principles
        self.intersect_curve_adaptive(other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        self.intersect_plane_nurbs(plane, tolerance)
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

    fn offset(&self, distance: f64, normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        // For NURBS curves, create an offset curve by moving control points
        // This is a simplified implementation - production would use proper offset algorithms
        let offset_vector = *normal * distance;
        let offset_points: Vec<Point3> = self
            .control_points
            .iter()
            .map(|p| *p + offset_vector)
            .collect();

        Ok(Box::new(NurbsCurve {
            degree: self.degree,
            control_points: offset_points,
            weights: self.weights.clone(),
            knots: self.knots.clone(),
            range: self.range,
        }))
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

    fn intersect_plane_nurbs(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        // NURBS-plane intersection using subdivision
        let mut parameters = Vec::new();

        // Compute signed distances of control points to plane
        let mut distances = Vec::new();
        for i in 0..self.control_points.len() {
            let point = Point3::new(
                self.control_points[i].x,
                self.control_points[i].y,
                self.control_points[i].z,
            );
            let distance = plane.normal.dot(&(point - plane.origin));
            distances.push(distance);
        }

        // Check for sign changes
        let mut intervals = Vec::new();
        for i in 0..distances.len() - 1 {
            if distances[i] * distances[i + 1] <= 0.0 {
                // Sign change - potential intersection
                let t_start = self.knots[i + self.degree];
                let t_end = self.knots[i + self.degree + 1];
                intervals.push((t_start, t_end));
            }
        }

        // Refine each interval
        for (t_start, t_end) in intervals {
            if let Some(t) = self.refine_plane_intersection(plane, t_start, t_end, tolerance) {
                parameters.push(t);
            }
        }

        // Remove duplicates
        parameters.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        parameters.dedup_by(|a, b| (*a - *b).abs() < 1e-10);

        parameters
    }

    fn refine_plane_intersection(
        &self,
        plane: &crate::primitives::surface::Plane,
        mut t_min: f64,
        mut t_max: f64,
        tolerance: Tolerance,
    ) -> Option<f64> {
        const MAX_ITERATIONS: usize = 50;

        for _ in 0..MAX_ITERATIONS {
            let t_mid = (t_min + t_max) * 0.5;
            let p_mid = self.evaluate(t_mid).ok()?;
            let distance = plane.normal.dot(&(p_mid.position - plane.origin));

            if distance.abs() < tolerance.distance() {
                return Some(t_mid);
            }

            let p_min = self.evaluate(t_min).ok()?;
            let distance_min = plane.normal.dot(&(p_min.position - plane.origin));

            if distance * distance_min < 0.0 {
                t_max = t_mid;
            } else {
                t_min = t_mid;
            }

            if t_max - t_min < 1e-10 {
                break;
            }
        }

        None
    }
}

impl NurbsCurve {
    /// Advanced NURBS-NURBS intersection using Bezier clipping algorithm
    /// References: Sederberg & Nishita (1990), "Curve intersection using Bézier clipping"
    fn intersect_nurbs_bezier_clipping(
        &self,
        other: &NurbsCurve,
        tolerance: Tolerance,
    ) -> Vec<CurveIntersection> {
        let mut intersections = Vec::new();
        let mut curve_pairs = vec![(
            (self.clone().into_bezier_segments(), (0.0, 1.0)),
            (other.clone().into_bezier_segments(), (0.0, 1.0)),
        )];

        const MAX_ITERATIONS: usize = 50;
        const MIN_SEGMENT_SIZE: f64 = 1e-12;

        for _ in 0..MAX_ITERATIONS {
            let mut new_pairs = Vec::new();
            let mut converged = true;

            for ((curve1_segs, (t1_min, t1_max)), (curve2_segs, (t2_min, t2_max))) in curve_pairs {
                let param_size1 = t1_max - t1_min;
                let param_size2 = t2_max - t2_min;

                if param_size1 < MIN_SEGMENT_SIZE || param_size2 < MIN_SEGMENT_SIZE {
                    // Converged to intersection
                    let t1 = (t1_min + t1_max) * 0.5;
                    let t2 = (t2_min + t2_max) * 0.5;

                    if let (Ok(p1), Ok(p2)) = (self.evaluate(t1), other.evaluate(t2)) {
                        let distance = (p1.position - p2.position).magnitude();
                        if distance < tolerance.distance() {
                            intersections.push(CurveIntersection {
                                t1,
                                t2,
                                point: (p1.position + p2.position) * 0.5,
                                intersection_type: self
                                    .classify_intersection_type(&p1, &p2, tolerance),
                            });
                        }
                    }
                    continue;
                }

                // Apply Bezier clipping to each segment pair
                for (seg1, (_s1_min, _s1_max)) in &curve1_segs {
                    for (seg2, (_s2_min, _s2_max)) in &curve2_segs {
                        if let Some((new_s1_range, new_s2_range)) =
                            self.bezier_clip_segments(seg1, seg2, tolerance)
                        {
                            // Map back to global parameter space
                            let global_t1_min = t1_min + (t1_max - t1_min) * new_s1_range.0;
                            let global_t1_max = t1_min + (t1_max - t1_min) * new_s1_range.1;
                            let global_t2_min = t2_min + (t2_max - t2_min) * new_s2_range.0;
                            let global_t2_max = t2_min + (t2_max - t2_min) * new_s2_range.1;

                            // Extract corresponding curve segments
                            if let (Ok(sub1), Ok(sub2)) = (
                                self.extract_bezier_segment(global_t1_min, global_t1_max),
                                other.extract_bezier_segment(global_t2_min, global_t2_max),
                            ) {
                                new_pairs.push((
                                    (vec![(sub1, (0.0, 1.0))], (global_t1_min, global_t1_max)),
                                    (vec![(sub2, (0.0, 1.0))], (global_t2_min, global_t2_max)),
                                ));
                                converged = false;
                            }
                        }
                    }
                }
            }

            if converged || new_pairs.is_empty() {
                break;
            }

            curve_pairs = new_pairs;
        }

        // Remove duplicate intersections
        self.deduplicate_intersections(&mut intersections, tolerance);
        intersections
    }

    /// Bezier clipping between two Bezier curve segments
    /// Returns clipped parameter ranges if intersection is possible
    fn bezier_clip_segments(
        &self,
        seg1: &BezierSegment,
        seg2: &BezierSegment,
        tolerance: Tolerance,
    ) -> Option<((f64, f64), (f64, f64))> {
        // Compute distance curve between control polygons
        let distance_curve = self.compute_distance_curve(seg1, seg2)?;

        // Find parameter ranges where distance curve might cross zero
        let zero_crossings = self.find_zero_crossings(&distance_curve, tolerance)?;

        if zero_crossings.is_empty() {
            return None; // No intersections possible
        }

        // Apply clipping based on convex hull properties
        let (t1_min, t1_max) = self.clip_parameter_range(seg1, &zero_crossings)?;
        let (t2_min, t2_max) = self.clip_parameter_range(seg2, &zero_crossings)?;

        Some(((t1_min, t1_max), (t2_min, t2_max)))
    }

    /// Convert NURBS curve to Bezier segments for clipping
    fn into_bezier_segments(&self) -> Vec<(BezierSegment, (f64, f64))> {
        let mut segments = Vec::new();

        // Find all unique knot values in the effective range
        let mut knot_values = Vec::new();
        let start_knot = self.knots[self.degree];
        let end_knot = self.knots[self.control_points.len()];

        for &knot in &self.knots {
            if knot >= start_knot && knot <= end_knot && !knot_values.contains(&knot) {
                knot_values.push(knot);
            }
        }
        knot_values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        // Extract Bezier segment for each knot span
        for i in 0..knot_values.len() - 1 {
            let t_start = knot_values[i];
            let t_end = knot_values[i + 1];

            if (t_end - t_start).abs() > 1e-10 {
                if let Ok(segment) = self.extract_bezier_segment(t_start, t_end) {
                    let param_start = (t_start - start_knot) / (end_knot - start_knot);
                    let param_end = (t_end - start_knot) / (end_knot - start_knot);
                    segments.push((segment, (param_start, param_end)));
                }
            }
        }

        segments
    }

    /// Extract Bezier segment from NURBS curve using knot insertion
    fn extract_bezier_segment(&self, t_start: f64, t_end: f64) -> MathResult<BezierSegment> {
        // Make a working copy
        let mut work_curve = self.clone();

        // Insert knots to isolate the segment
        work_curve.insert_knot(t_start, self.degree)?;
        work_curve.insert_knot(t_end, self.degree)?;

        // Find the knot span containing t_start in the modified curve.
        // Inline binary search (same algorithm as math::bspline::KnotVector::find_span)
        // — after inserting t_start with full multiplicity, the span index is the
        // last knot position equal to t_start, which anchors the Bezier segment.
        let start_idx = {
            let n = work_curve.control_points.len() - 1;
            let degree = work_curve.degree;
            let knots = &work_curve.knots;
            if t_start >= knots[n + 1] {
                n
            } else if t_start <= knots[degree] {
                degree
            } else {
                let mut low = degree;
                let mut high = n + 1;
                let mut mid = (low + high) / 2;
                while t_start < knots[mid] || t_start >= knots[mid + 1] {
                    if t_start < knots[mid] {
                        high = mid;
                    } else {
                        low = mid;
                    }
                    mid = (low + high) / 2;
                }
                mid
            }
        };
        let control_points: Vec<Point4> = (0..=self.degree)
            .map(|i| {
                let cp = work_curve.control_points[start_idx - self.degree + i];
                let w = work_curve.weights[start_idx - self.degree + i];
                Point4::new(cp.x * w, cp.y * w, cp.z * w, w)
            })
            .collect();

        Ok(BezierSegment {
            degree: self.degree,
            control_points,
        })
    }

    /// Compute distance curve between two Bezier segments
    fn compute_distance_curve(
        &self,
        seg1: &BezierSegment,
        seg2: &BezierSegment,
    ) -> Option<DistanceCurve> {
        // Compute all pairwise distances between control points
        let mut distance_coeffs = Vec::new();

        for i in 0..=seg1.degree {
            for j in 0..=seg2.degree {
                let cp1 = seg1.dehomogenize_point(i)?;
                let cp2 = seg2.dehomogenize_point(j)?;
                let dist_sq = cp1.distance_squared(&cp2);
                distance_coeffs.push(dist_sq);
            }
        }

        Some(DistanceCurve {
            coefficients: distance_coeffs,
            degree1: seg1.degree,
            degree2: seg2.degree,
        })
    }

    /// Find zero crossings in distance curve using Sturm sequences
    fn find_zero_crossings(
        &self,
        distance_curve: &DistanceCurve,
        tolerance: Tolerance,
    ) -> Option<Vec<f64>> {
        // Implement Sturm sequence for polynomial root finding
        let polynomial = distance_curve.to_polynomial();
        let roots = self.sturm_sequence_roots(&polynomial, tolerance)?;

        // Filter roots in [0,1] interval
        let valid_roots: Vec<f64> = roots
            .into_iter()
            .filter(|&t| (0.0..=1.0).contains(&t))
            .collect();

        Some(valid_roots)
    }

    /// Apply clipping to parameter range based on convex hull
    fn clip_parameter_range(
        &self,
        segment: &BezierSegment,
        zero_crossings: &[f64],
    ) -> Option<(f64, f64)> {
        if zero_crossings.is_empty() {
            return None;
        }

        // Use convex hull of control points to determine valid parameter range
        let hull = segment.compute_convex_hull()?;
        let (t_min, t_max) = hull.parameter_bounds();

        // Intersect with zero crossing ranges
        let crossing_min = zero_crossings
            .iter()
            .fold(f64::INFINITY, |acc, &x| acc.min(x));
        let crossing_max = zero_crossings
            .iter()
            .fold(f64::NEG_INFINITY, |acc, &x| acc.max(x));

        let final_min = t_min.max(crossing_min).max(0.0);
        let final_max = t_max.min(crossing_max).min(1.0);

        if final_min < final_max {
            Some((final_min, final_max))
        } else {
            None
        }
    }

    /// Classify intersection type based on curve derivatives
    fn classify_intersection_type(
        &self,
        p1: &CurvePoint,
        p2: &CurvePoint,
        tolerance: Tolerance,
    ) -> IntersectionType {
        let tangent_dot = p1
            .derivative1
            .normalize()
            .unwrap_or(Vector3::X)
            .dot(&p2.derivative1.normalize().unwrap_or(Vector3::X))
            .abs();

        // Tangent intersection ⇔ unit tangents aligned ⇔ |t_a · t_b| ≈ 1.
        if tangent_dot > 1.0 - tolerance.aligned_threshold() {
            IntersectionType::Tangent
        } else {
            IntersectionType::Transverse
        }
    }

    /// NURBS-Line intersection using projection and root finding
    fn intersect_nurbs_line(&self, line: &Line, tolerance: Tolerance) -> Vec<CurveIntersection> {
        let mut intersections = Vec::new();

        // Project NURBS curve onto line direction
        let line_dir = line.direction().normalize().unwrap_or(Vector3::X);
        let line_start = line.start;

        // Create distance function: ||C(t) - (P + s*D)||²
        // where C(t) is NURBS curve, P is line start, D is line direction
        let distance_samples = 1000;
        let mut candidates = Vec::new();

        for i in 0..distance_samples {
            let t = i as f64 / (distance_samples - 1) as f64;
            if let Ok(curve_point) = self.evaluate(t) {
                let to_curve = curve_point.position - line_start;
                let projected_length = to_curve.dot(&line_dir);
                let projected_point = line_start + line_dir * projected_length;
                let distance = (curve_point.position - projected_point).magnitude();

                if distance < tolerance.distance() * 2.0 {
                    // Check if projection is within line segment
                    if projected_length >= 0.0 && projected_length <= line.length() {
                        candidates.push((t, projected_length / line.length()));
                    }
                }
            }
        }

        // Refine candidates using Newton-Raphson
        for (t_curve, t_line) in candidates {
            if let Some(refined) =
                self.refine_nurbs_line_intersection(line, t_curve, t_line, tolerance)
            {
                // Check for duplicates
                let is_duplicate = intersections.iter().any(|existing: &CurveIntersection| {
                    (existing.t1 - refined.t1).abs() < tolerance.distance()
                        && (existing.t2 - refined.t2).abs() < tolerance.distance()
                });

                if !is_duplicate {
                    intersections.push(refined);
                }
            }
        }

        intersections
    }

    /// NURBS-Arc intersection using subdivision and geometric tests
    fn intersect_nurbs_arc(&self, arc: &Arc, tolerance: Tolerance) -> Vec<CurveIntersection> {
        let mut intersections = Vec::new();

        // Use adaptive subdivision approach
        let mut parameter_intervals = vec![(0.0, 1.0)];
        const MAX_DEPTH: usize = 20;
        const MIN_INTERVAL_SIZE: f64 = 1e-10;

        for _depth in 0..MAX_DEPTH {
            let mut new_intervals = Vec::new();
            let mut found_intersections = false;

            for (t_start, t_end) in parameter_intervals {
                let interval_size = t_end - t_start;
                if interval_size < MIN_INTERVAL_SIZE {
                    // Converged - check for intersection
                    let t_mid = (t_start + t_end) * 0.5;
                    if let Ok(curve_point) = self.evaluate(t_mid) {
                        // Check if point is near arc
                        let to_center = curve_point.position - arc.center;
                        let dist_to_center = to_center.magnitude();

                        if (dist_to_center - arc.radius).abs() < tolerance.distance() {
                            // Check if point is within arc's angular range
                            let projected = to_center - arc.normal * to_center.dot(&arc.normal);
                            if let Ok(angle) = arc.x_axis.angle(&projected) {
                                if angle >= arc.start_angle
                                    && angle <= arc.start_angle + arc.sweep_angle
                                {
                                    let arc_t = (angle - arc.start_angle) / arc.sweep_angle;
                                    intersections.push(CurveIntersection {
                                        t1: t_mid,
                                        t2: arc_t,
                                        point: curve_point.position,
                                        intersection_type: IntersectionType::Transverse,
                                    });
                                    found_intersections = true;
                                }
                            }
                        }
                    }
                    continue;
                }

                // Check if interval might contain intersection
                let bbox = match self.compute_parameter_bbox(t_start, t_end) {
                    Some(bbox) => bbox,
                    None => continue,
                };
                let (arc_min, arc_max) = arc.bounding_box();
                let arc_bbox = crate::math::BBox::new(arc_min, arc_max);

                if bbox.intersects_tolerance(&arc_bbox, tolerance) {
                    // Subdivide interval
                    let t_mid = (t_start + t_end) * 0.5;
                    new_intervals.push((t_start, t_mid));
                    new_intervals.push((t_mid, t_end));
                }
            }

            if new_intervals.is_empty() || found_intersections {
                break;
            }

            parameter_intervals = new_intervals;
        }

        // Remove duplicates
        self.deduplicate_intersections(&mut intersections, tolerance);
        intersections
    }

    /// Sampled bounding box of `self` over a parameter interval.
    fn compute_parameter_bbox(&self, t_start: f64, t_end: f64) -> Option<BBox> {
        let samples = 20;
        let mut min_pt = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max_pt = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for i in 0..=samples {
            let t = t_start + (t_end - t_start) * (i as f64 / samples as f64);
            if let Ok(curve_point) = self.evaluate(t) {
                let p = curve_point.position;
                min_pt.x = min_pt.x.min(p.x);
                min_pt.y = min_pt.y.min(p.y);
                min_pt.z = min_pt.z.min(p.z);
                max_pt.x = max_pt.x.max(p.x);
                max_pt.y = max_pt.y.max(p.y);
                max_pt.z = max_pt.z.max(p.z);
            }
        }
        if min_pt.x.is_finite() && max_pt.x.is_finite() {
            Some(BBox::new(min_pt, max_pt))
        } else {
            None
        }
    }

    /// General curve–curve intersection by recursive bounding-box
    /// subdivision, refined by Gauss–Newton.
    ///
    /// A parameter-interval pair `(I1, I2)` is discarded as soon as the
    /// sampled bounding boxes of `self` over `I1` and `other` over `I2` are
    /// disjoint (each inflated by the distance tolerance so touching/near-
    /// tangent crossings survive). Surviving pairs are subdivided — both
    /// intervals, four children — until both are below a parameter threshold,
    /// at which point the midpoint pair seeds a Gauss–Newton polish that
    /// drives `C1(t1) − C2(t2)` to zero. Confirmed roots within tolerance are
    /// recorded and de-duplicated.
    ///
    /// Unlike the previous implementation this tightens BOTH curves' boxes
    /// (the old code compared each sub-interval of `self` against the WHOLE
    /// bounding box of `other`) and reaches its acceptance test within the
    /// iteration budget (the old `1e-12` threshold was unreachable in 20
    /// halvings of `[0,1]`), so it actually finds intersections.
    fn intersect_curve_adaptive(
        &self,
        other: &dyn Curve,
        tolerance: Tolerance,
    ) -> Vec<CurveIntersection> {
        // Sampled bounding box of an arbitrary curve over [lo, hi], inflated by
        // `pad` so the disjointness test is conservative.
        fn param_bbox(curve: &dyn Curve, lo: f64, hi: f64, pad: f64) -> Option<BBox> {
            const SAMPLES: usize = 12;
            let mut min_pt = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
            let mut max_pt = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            for i in 0..=SAMPLES {
                let t = lo + (hi - lo) * (i as f64 / SAMPLES as f64);
                if let Ok(cp) = curve.evaluate(t) {
                    let p = cp.position;
                    min_pt.x = min_pt.x.min(p.x);
                    min_pt.y = min_pt.y.min(p.y);
                    min_pt.z = min_pt.z.min(p.z);
                    max_pt.x = max_pt.x.max(p.x);
                    max_pt.y = max_pt.y.max(p.y);
                    max_pt.z = max_pt.z.max(p.z);
                }
            }
            if !min_pt.x.is_finite() || !max_pt.x.is_finite() {
                return None;
            }
            let pad_v = Vector3::new(pad, pad, pad);
            Some(BBox::new(min_pt - pad_v, max_pt + pad_v))
        }

        let dist_tol = tolerance.distance();
        // Inflate boxes by a hair more than the accept tolerance so that a true
        // tangential contact (whose boxes only just touch) is never pruned.
        let pad = dist_tol.max(1e-9);
        // Accept a cell once both curve pieces are smaller than this geometric
        // size, then let Gauss–Newton drive to full accuracy. Tying the
        // recursion floor to geometry (chord length) rather than parameter span
        // bounds the cell count by the distance scale: a transverse crossing
        // collapses to a thin (t1,t2) corridor that terminates in a handful of
        // levels, instead of subdividing a long straight piece down to 1e-7.
        let geo_eps = dist_tol.max(1e-4);
        const PARAM_FLOOR: f64 = 1e-9; // guard against infinite recursion
        const MAX_PAIRS: usize = 200_000;
        const MAX_HITS: usize = 4096; // bail out on degenerate overlapping contact

        // Cheap geometric size of a curve piece (two-chord polyline length).
        let chord = |curve: &dyn Curve, lo: f64, hi: f64| -> f64 {
            match (
                curve.evaluate(lo),
                curve.evaluate((lo + hi) * 0.5),
                curve.evaluate(hi),
            ) {
                (Ok(a), Ok(m), Ok(b)) => {
                    (m.position - a.position).magnitude() + (b.position - m.position).magnitude()
                }
                _ => f64::INFINITY,
            }
        };

        let mut intersections: Vec<CurveIntersection> = Vec::new();
        let mut stack: Vec<(f64, f64, f64, f64)> = vec![(0.0, 1.0, 0.0, 1.0)];
        let mut processed = 0usize;

        while let Some((a1, b1, a2, b2)) = stack.pop() {
            processed += 1;
            if processed > MAX_PAIRS || intersections.len() > MAX_HITS {
                break;
            }

            let bbox1 = match param_bbox(self, a1, b1, pad) {
                Some(b) => b,
                None => continue,
            };
            let bbox2 = match param_bbox(other, a2, b2, pad) {
                Some(b) => b,
                None => continue,
            };
            if !bbox1.intersects(&bbox2) {
                continue;
            }

            // A piece is "small" once its chord is below the geometric floor or
            // its parameter span hits the recursion guard.
            let small1 = chord(self, a1, b1) < geo_eps || (b1 - a1) < PARAM_FLOOR;
            let small2 = chord(other, a2, b2) < geo_eps || (b2 - a2) < PARAM_FLOOR;
            if small1 && small2 {
                // Converged: polish the midpoint pair to full accuracy.
                if let Some(hit) =
                    self.refine_intersection(other, (a1 + b1) * 0.5, (a2 + b2) * 0.5, tolerance)
                {
                    intersections.push(hit);
                }
                continue;
            }

            // Subdivide the geometrically-large side(s). Splitting only the
            // larger side keeps the surviving-pair count near-linear for
            // transverse intersections instead of blowing up 4× per level.
            let m1 = (a1 + b1) * 0.5;
            let m2 = (a2 + b2) * 0.5;
            let split1 = !small1;
            let split2 = !small2;
            match (split1, split2) {
                (true, true) => {
                    stack.push((a1, m1, a2, m2));
                    stack.push((a1, m1, m2, b2));
                    stack.push((m1, b1, a2, m2));
                    stack.push((m1, b1, m2, b2));
                }
                (true, false) => {
                    stack.push((a1, m1, a2, b2));
                    stack.push((m1, b1, a2, b2));
                }
                (false, true) => {
                    stack.push((a1, b1, a2, m2));
                    stack.push((a1, b1, m2, b2));
                }
                (false, false) => unreachable!("handled by the converged branch above"),
            }
        }

        self.deduplicate_intersections(&mut intersections, tolerance);
        intersections
    }

    /// Gauss–Newton refinement of an intersection seed: minimise
    /// `‖C1(t1) − C2(t2)‖` by solving the 2×2 normal equations of the 3×2
    /// Jacobian `[C1′(t1), −C2′(t2)]` each step. Returns a confirmed
    /// intersection only if the residual falls within the distance tolerance.
    fn refine_intersection(
        &self,
        other: &dyn Curve,
        mut t1: f64,
        mut t2: f64,
        tolerance: Tolerance,
    ) -> Option<CurveIntersection> {
        let dist_tol = tolerance.distance();
        let mut p1 = self.evaluate(t1).ok()?;
        let mut p2 = other.evaluate(t2).ok()?;

        for _ in 0..16 {
            let r = p1.position - p2.position;
            if r.magnitude() <= dist_tol * 0.5 {
                break;
            }
            let d1 = p1.derivative1;
            let d2 = p2.derivative1;
            // Normal equations J^T J Δ = -J^T r, J = [d1, -d2].
            let a = d1.dot(&d1);
            let b = -d1.dot(&d2);
            let c = d2.dot(&d2);
            let det = a * c - b * b;
            if det.abs() < 1e-18 {
                break; // parallel tangents — Gauss–Newton step undefined
            }
            let g1 = -d1.dot(&r);
            let g2 = d2.dot(&r);
            let delta1 = (c * g1 - b * g2) / det;
            let delta2 = (a * g2 - b * g1) / det;
            t1 = (t1 + delta1).clamp(0.0, 1.0);
            t2 = (t2 + delta2).clamp(0.0, 1.0);
            p1 = self.evaluate(t1).ok()?;
            p2 = other.evaluate(t2).ok()?;
            if delta1.abs() < 1e-12 && delta2.abs() < 1e-12 {
                break;
            }
        }

        if (p1.position - p2.position).magnitude() <= dist_tol {
            Some(CurveIntersection {
                t1,
                t2,
                point: (p1.position + p2.position) * 0.5,
                intersection_type: self.classify_intersection_type(&p1, &p2, tolerance),
            })
        } else {
            None
        }
    }

    /// Remove duplicate intersections
    fn deduplicate_intersections(
        &self,
        intersections: &mut Vec<CurveIntersection>,
        tolerance: Tolerance,
    ) {
        let mut i = 0;
        while i < intersections.len() {
            let mut j = i + 1;
            while j < intersections.len() {
                let dist = (intersections[i].point - intersections[j].point).magnitude();
                let param_dist1 = (intersections[i].t1 - intersections[j].t1).abs();
                let param_dist2 = (intersections[i].t2 - intersections[j].t2).abs();

                if dist < tolerance.distance()
                    || (param_dist1 < tolerance.distance() && param_dist2 < tolerance.distance())
                {
                    intersections.remove(j);
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }

    /// Sturm sequence root finding for polynomial
    fn sturm_sequence_roots(
        &self,
        polynomial: &Polynomial,
        tolerance: Tolerance,
    ) -> Option<Vec<f64>> {
        if polynomial.coefficients.is_empty() {
            return Some(vec![]);
        }

        // Build Sturm sequence
        let mut sequence = vec![polynomial.clone()];
        let mut current = polynomial.derivative();

        while !current.coefficients.is_empty()
            && current
                .coefficients
                .iter()
                .any(|&c| c.abs() > tolerance.distance())
        {
            sequence.push(current.clone());

            // Compute polynomial remainder (simplified division)
            let remainder = self.polynomial_remainder(&sequence[sequence.len() - 2], &current);

            // Negate remainder for Sturm sequence
            let mut neg_remainder = remainder;
            for coeff in &mut neg_remainder.coefficients {
                *coeff = -*coeff;
            }

            current = neg_remainder;
        }

        if sequence.len() < 2 {
            return Some(vec![]);
        }

        // Count sign changes to find roots in [0,1]
        let roots = self.isolate_roots(&sequence, 0.0, 1.0, tolerance);
        Some(roots)
    }

    /// Polynomial remainder computation (simplified)
    fn polynomial_remainder(&self, dividend: &Polynomial, divisor: &Polynomial) -> Polynomial {
        if divisor.coefficients.is_empty() || divisor.coefficients.iter().all(|&c| c.abs() < 1e-15)
        {
            return Polynomial {
                coefficients: vec![0.0],
            };
        }

        let mut remainder = dividend.clone();
        let divisor_degree = divisor.coefficients.len() - 1;

        while remainder.coefficients.len() > divisor.coefficients.len() {
            let remainder_degree = remainder.coefficients.len() - 1;
            let leading_coeff_ratio =
                remainder.coefficients[remainder_degree] / divisor.coefficients[divisor_degree];

            // Subtract divisor * leading_coeff_ratio * x^(degree_diff)
            let degree_diff = remainder_degree - divisor_degree;
            for i in 0..=divisor_degree {
                if degree_diff + i < remainder.coefficients.len() {
                    remainder.coefficients[degree_diff + i] -=
                        leading_coeff_ratio * divisor.coefficients[i];
                }
            }

            // Remove leading zero
            remainder.coefficients.pop();
        }

        remainder
    }

    /// Isolate roots using bisection and sign counting
    fn isolate_roots(
        &self,
        sturm_sequence: &[Polynomial],
        a: f64,
        b: f64,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        let mut roots = Vec::new();

        // Count sign changes at endpoints
        let sign_changes_a = self.count_sign_changes(sturm_sequence, a);
        let sign_changes_b = self.count_sign_changes(sturm_sequence, b);
        let num_roots = sign_changes_a - sign_changes_b;

        if num_roots == 0 {
            return roots;
        }

        if num_roots == 1 {
            // Single root - use Newton-Raphson refinement
            if let Some(root) =
                self.newton_raphson_root(&sturm_sequence[0], (a + b) * 0.5, tolerance)
            {
                if root >= a && root <= b {
                    roots.push(root);
                }
            }
            return roots;
        }

        // Multiple roots - subdivide
        if (b - a).abs() > tolerance.distance() {
            let mid = (a + b) * 0.5;
            roots.extend(self.isolate_roots(sturm_sequence, a, mid, tolerance));
            roots.extend(self.isolate_roots(sturm_sequence, mid, b, tolerance));
        }

        roots
    }

    /// Count sign changes in Sturm sequence at point t
    fn count_sign_changes(&self, sequence: &[Polynomial], t: f64) -> usize {
        let mut changes = 0;
        let mut prev_sign = 0;

        for poly in sequence {
            let value = poly.evaluate(t);
            let current_sign = if value > 0.0 {
                1
            } else if value < 0.0 {
                -1
            } else {
                0
            };

            if current_sign != 0 {
                if prev_sign != 0 && prev_sign != current_sign {
                    changes += 1;
                }
                prev_sign = current_sign;
            }
        }

        changes
    }

    /// Newton-Raphson root refinement
    fn newton_raphson_root(
        &self,
        polynomial: &Polynomial,
        initial_guess: f64,
        tolerance: Tolerance,
    ) -> Option<f64> {
        let derivative = polynomial.derivative();
        let mut x = initial_guess;

        for _ in 0..50 {
            // Max iterations
            let f = polynomial.evaluate(x);
            let df = derivative.evaluate(x);

            if f.abs() < tolerance.distance() {
                return Some(x);
            }

            if df.abs() < 1e-15 {
                break; // Derivative too small
            }

            let new_x = x - f / df;
            if (new_x - x).abs() < tolerance.distance() {
                return Some(new_x);
            }

            x = new_x;
        }

        None
    }

    /// Refine NURBS-Line intersection using Newton-Raphson
    fn refine_nurbs_line_intersection(
        &self,
        line: &Line,
        t_curve: f64,
        t_line: f64,
        tolerance: Tolerance,
    ) -> Option<CurveIntersection> {
        let mut t1 = t_curve;
        let mut t2 = t_line;

        for _ in 0..20 {
            // Max iterations
            let curve_eval = self.evaluate(t1).ok()?;
            let line_point = line.evaluate(t2).ok()?;

            let distance_vec = curve_eval.position - line_point.position;
            let distance = distance_vec.magnitude();

            if distance < tolerance.distance() {
                return Some(CurveIntersection {
                    t1,
                    t2,
                    point: (curve_eval.position + line_point.position) * 0.5,
                    intersection_type: IntersectionType::Transverse,
                });
            }

            // Newton-Raphson step for curve-line distance minimization
            let line_dir = line.direction().normalize().unwrap_or(Vector3::X);
            let curve_tangent = curve_eval.derivative1;

            // Jacobian matrix for [F1(t1,t2), F2(t1,t2)] = [distance_x, distance_y]
            let j11 = curve_tangent.dot(&distance_vec.normalize().unwrap_or(Vector3::X));
            let j12 = -line_dir.dot(&distance_vec.normalize().unwrap_or(Vector3::X));

            // Solve linear system (simplified)
            if j11.abs() > 1e-10 {
                let dt1 = -distance / j11;
                t1 = (t1 + 0.5 * dt1).clamp(0.0, 1.0);
            }

            if j12.abs() > 1e-10 {
                let dt2 = -distance / j12;
                t2 = (t2 + 0.5 * dt2).clamp(0.0, 1.0);
            }
        }

        None
    }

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
        // Chord-length parameters.
        let chords: Vec<f64> = points.windows(2).map(|w| w[0].distance(&w[1])).collect();
        let total: f64 = chords.iter().sum();
        if !(total > 0.0) || chords.iter().any(|c| !(*c > 0.0)) {
            return None;
        }
        let mut params = Vec::with_capacity(n);
        params.push(0.0);
        let mut acc = 0.0;
        for c in &chords {
            acc += c;
            params.push(acc / total);
        }
        params[n - 1] = 1.0;
        // Averaged knots: p+1 zeros, n-p-1 averages, p+1 ones.
        let mut knots = vec![0.0; p + 1];
        for j in 1..n - p {
            knots.push(params[j..j + p].iter().sum::<f64>() / p as f64);
        }
        knots.extend(std::iter::repeat(1.0).take(p + 1));
        // Basis functions at u in span `span` (The NURBS Book A2.2).
        let basis = |span: usize, u: f64| -> Vec<f64> {
            let mut left = vec![0.0; p + 1];
            let mut right = vec![0.0; p + 1];
            let mut out = vec![0.0; p + 1];
            out[0] = 1.0;
            for j in 1..=p {
                left[j] = u - knots[span + 1 - j];
                right[j] = knots[span + j] - u;
                let mut saved = 0.0;
                for r in 0..j {
                    let denom = right[r + 1] + left[j - r];
                    let temp = if denom != 0.0 { out[r] / denom } else { 0.0 };
                    out[r] = saved + right[r + 1] * temp;
                    saved = left[j - r] * temp;
                }
                out[j] = saved;
            }
            out
        };
        let find_span = |u: f64| -> usize {
            if u >= knots[n] {
                return n - 1;
            }
            let (mut lo, mut hi) = (p, n);
            let mut mid = (lo + hi) / 2;
            while u < knots[mid] || u >= knots[mid + 1] {
                if u < knots[mid] {
                    hi = mid;
                } else {
                    lo = mid;
                }
                mid = (lo + hi) / 2;
            }
            mid
        };
        // Collocation matrix in BAND storage: row k holds columns k-p ..= k+p
        // at offsets 0 ..= 2p (the averaged knots keep every nonzero there,
        // and elimination without pivoting fills nothing outside the band).
        let width = 2 * p + 1;
        let mut band = vec![vec![0.0_f64; width]; n];
        let at = |row: usize, col: usize| -> Option<usize> {
            (col + p >= row && col <= row + p).then(|| col + p - row)
        };
        for (k, &u) in params.iter().enumerate() {
            let span = find_span(u);
            for (i, b) in basis(span, u).into_iter().enumerate() {
                if b == 0.0 {
                    continue;
                }
                let off = at(k, span - p + i)?;
                band[k][off] = b;
            }
        }
        let mut rhs: Vec<[f64; 3]> = points.iter().map(|q| [q.x, q.y, q.z]).collect();
        // Banded Gaussian elimination, no pivoting (totally positive).
        for col in 0..n {
            let pivot = band[col][p];
            if !(pivot.abs() > 1e-14) {
                return None;
            }
            let last_row = (col + p).min(n - 1);
            let last_col = (col + p).min(n - 1);
            for row in col + 1..=last_row {
                let Some(off_rc) = at(row, col) else {
                    continue;
                };
                let f = band[row][off_rc] / pivot;
                if f == 0.0 {
                    continue;
                }
                for c in col..=last_col {
                    if let (Some(o_row), Some(o_col)) = (at(row, c), at(col, c)) {
                        band[row][o_row] -= f * band[col][o_col];
                    }
                }
                for d in 0..3 {
                    rhs[row][d] -= f * rhs[col][d];
                }
            }
        }
        let mut ctrl = vec![[0.0_f64; 3]; n];
        for row in (0..n).rev() {
            let last_col = (row + p).min(n - 1);
            let mut acc = rhs[row];
            for c in row + 1..=last_col {
                if let Some(o) = at(row, c) {
                    for d in 0..3 {
                        acc[d] -= band[row][o] * ctrl[c][d];
                    }
                }
            }
            for d in 0..3 {
                ctrl[row][d] = acc[d] / band[row][p];
            }
        }
        if ctrl.iter().flatten().any(|x| !x.is_finite()) {
            return None;
        }
        let control_points = ctrl
            .into_iter()
            .map(|c| Point3::new(c[0], c[1], c[2]))
            .collect();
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
            arc: Arc {
                center: self.arc.center,
                normal: -self.arc.normal,
                x_axis: self.arc.x_axis,
                radius: self.arc.radius,
                start_angle: self.arc.start_angle + self.arc.sweep_angle,
                sweep_angle: -self.arc.sweep_angle,
                range: self.arc.range,
            },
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
        let r = self.arc.radius;
        let c = self.arc.center;
        let min = Point3::new(c.x - r, c.y - r, c.z - r);
        let max = Point3::new(c.x + r, c.y + r, c.z + r);
        (min, max)
    }

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        self.arc.intersect_curve(other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        self.arc.intersect_plane(plane, tolerance)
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
        let normal = self.major_axis.cross(&self.minor_axis).normalize().ok()?;
        crate::primitives::surface::Plane::new(self.center, normal, Vector3::new(1.0, 0.0, 0.0))
            .ok()
    }

    fn reversed(&self) -> Box<dyn Curve> {
        Box::new(Ellipse {
            center: self.center,
            major_axis: self.major_axis,
            minor_axis: -self.minor_axis, // Reverse minor axis to reverse direction
            major_length: self.major_length,
            minor_length: self.minor_length,
            range: self.range,
        })
    }

    fn transform(&self, matrix: &Matrix4) -> Box<dyn Curve> {
        let new_center = matrix.transform_point(&self.center);
        let new_major = matrix.transform_vector(&self.major_axis);
        let new_minor = matrix.transform_vector(&self.minor_axis);

        // Note: transformation may not preserve ellipse shape if matrix includes non-uniform scaling
        Box::new(
            Ellipse::new(
                new_center,
                new_major,
                new_minor,
                self.major_length,
                self.minor_length,
            )
            .unwrap_or_else(|_| self.clone()),
        )
    }

    fn arc_length_between(&self, t1: f64, t2: f64, tolerance: Tolerance) -> MathResult<f64> {
        // Ellipse arc length requires numerical integration (no closed form)
        let num_segments = ((t2 - t1).abs() / tolerance.distance()).ceil() as usize;
        let num_segments = num_segments.clamp(10, 1000);

        let dt = (t2 - t1) / (num_segments as f64);
        let mut length = 0.0;

        for i in 0..num_segments {
            let t = t1 + i as f64 * dt;
            let derivatives = self.evaluate_derivatives(t, 1)?;
            length += derivatives[0].magnitude() * dt;
        }

        Ok(length)
    }

    fn arc_length(&self, tolerance: Tolerance) -> f64 {
        self.arc_length_between(0.0, consts::TWO_PI, tolerance)
            .unwrap_or(0.0)
    }

    fn parameter_at_length(&self, length: f64, tolerance: Tolerance) -> MathResult<f64> {
        // Numerical solution - bisection method
        let total_length = self.arc_length(tolerance);
        if length <= 0.0 {
            return Ok(0.0);
        }
        if length >= total_length {
            return Ok(consts::TWO_PI);
        }

        let target_ratio = length / total_length;
        Ok(target_ratio * consts::TWO_PI) // Approximation
    }

    fn closest_point(&self, point: &Point3, tolerance: Tolerance) -> MathResult<(f64, Point3)> {
        // Numerical solution - sample points around ellipse
        let num_samples = (1.0 / tolerance.distance()).ceil() as usize;
        let num_samples = num_samples.clamp(100, 1000);

        let mut best_t = 0.0;
        let mut best_dist_sq = f64::INFINITY;
        let mut best_point = self.center;

        for i in 0..num_samples {
            let t = (i as f64) * consts::TWO_PI / (num_samples as f64);
            let curve_point = self.evaluate(t)?;
            let dist_sq = (*point - curve_point.position).magnitude_squared();

            if dist_sq < best_dist_sq {
                best_dist_sq = dist_sq;
                best_t = t;
                best_point = curve_point.position;
            }
        }

        Ok((best_t, best_point))
    }

    fn parameters_at_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<f64> {
        let mut parameters = Vec::new();
        let num_samples = 360; // Check every degree

        for i in 0..num_samples {
            let t = (i as f64) * consts::TWO_PI / (num_samples as f64);
            if let Ok(curve_point) = self.evaluate(t) {
                if (curve_point.position - *point).magnitude() < tolerance.distance() {
                    parameters.push(t);
                }
            }
        }

        parameters
    }

    fn split(&self, t: f64) -> MathResult<(Box<dyn Curve>, Box<dyn Curve>)> {
        // The kernel does not have a dedicated EllipticArc primitive yet,
        // so the two pieces are returned as NURBS curves. This is exact:
        // Ellipse::to_nurbs produces a degree-2 rational representation
        // (4 quarter-arc Bezier patches), and NurbsCurve::split is exact
        // via Boehm knot insertion.
        let nurbs = self.to_nurbs();
        nurbs.split(t)
    }

    fn subcurve(&self, t1: f64, t2: f64) -> MathResult<Box<dyn Curve>> {
        // Return NURBS representation for subcurve
        let nurbs = self.to_nurbs();
        nurbs.subcurve(t1, t2)
    }

    fn check_continuity(
        &self,
        other: &dyn Curve,
        at_end: bool,
        tolerance: Tolerance,
    ) -> Continuity {
        let self_t = if at_end { consts::TWO_PI } else { 0.0 };
        let other_t = if at_end {
            other.parameter_range().end
        } else {
            other.parameter_range().start
        };

        if let (Ok(self_point), Ok(other_point)) = (self.evaluate(self_t), other.evaluate(other_t))
        {
            let dist = (self_point.position - other_point.position).magnitude();
            if dist > tolerance.distance() {
                return Continuity::G0;
            }

            // Check tangent continuity
            match (self_point.tangent(), other_point.tangent()) {
                (Ok(t1), Ok(t2)) => {
                    // Clamp before acos: for near-identical unit tangents the dot
                    // rounds to 1+ε, and acos(>1)=NaN would misclassify the common
                    // G1 case as G0.
                    let tangent_angle = t1.dot(&t2).clamp(-1.0, 1.0).acos();
                    if tangent_angle < tolerance.angle() {
                        Continuity::G1
                    } else {
                        Continuity::G0
                    }
                }
                _ => Continuity::G0, // Can't determine tangent continuity
            }
        } else {
            Continuity::G0
        }
    }

    #[allow(clippy::expect_used)] // net below is a fixed, always-valid degree-2 rational ellipse
    fn to_nurbs(&self) -> NurbsCurve {
        // Exact rational representation of the full ellipse. An ellipse is the
        // affine image of the unit circle, and NURBS are affine-invariant, so
        // we map the standard 4-segment rational-quadratic unit-circle control
        // net through  c ↦ center + major_axis·(major_length·c.x)
        //                        + minor_axis·(minor_length·c.y).
        // The four segment-boundary points (weight 1) land on the ellipse; the
        // four "corner" points (weight cos 45° = √2/2) are the tangent
        // intersections. Sampling 9 points *on* the ellipse with unit weights
        // (the previous behaviour) is only a piecewise-parabola approximation
        // — the implicit residual reaches ~0.27 for a 4×2 ellipse.
        const W: f64 = std::f64::consts::FRAC_1_SQRT_2; // cos 45° = √2/2
                                                        // Unit-circle control net in (cos, sin) coordinates.
        let net: [(f64, f64); 9] = [
            (1.0, 0.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (-1.0, 1.0),
            (-1.0, 0.0),
            (-1.0, -1.0),
            (0.0, -1.0),
            (1.0, -1.0),
            (1.0, 0.0),
        ];
        let control_points: Vec<Point3> = net
            .iter()
            .map(|&(cx, cy)| {
                self.center
                    + self.major_axis * (self.major_length * cx)
                    + self.minor_axis * (self.minor_length * cy)
            })
            .collect();
        let weights = vec![1.0, W, 1.0, W, 1.0, W, 1.0, W, 1.0];
        let knots = vec![
            0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
        ];

        NurbsCurve::new(2, control_points, weights, knots).unwrap_or_else(|_| {
            // Unreachable: the net above is a fixed valid degree-2 NURBS.
            // A linear two-point fallback keeps the function total.
            NurbsCurve::new(
                1,
                vec![
                    self.center,
                    self.center + self.major_axis * self.major_length,
                ],
                vec![1.0, 1.0],
                vec![0.0, 0.0, 1.0, 1.0],
            )
            .expect("Fallback NURBS creation should not fail")
        })
    }

    fn type_name(&self) -> &'static str {
        "Ellipse"
    }

    fn bounding_box(&self) -> (Point3, Point3) {
        // Conservative bounding box
        let r = self.major_length.max(self.minor_length);
        let c = self.center;
        let min = Point3::new(c.x - r, c.y - r, c.z - r);
        let max = Point3::new(c.x + r, c.y + r, c.z + r);
        (min, max)
    }

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // Complex geometric intersection - delegate to NURBS
        let self_nurbs = self.to_nurbs();
        self_nurbs.intersect_curve(other, tolerance)
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        let mut intersections = Vec::new();
        let num_samples = 360; // Sample every degree

        for i in 0..num_samples {
            let t = (i as f64) * consts::TWO_PI / (num_samples as f64);
            if let Ok(point) = self.evaluate(t) {
                if plane.distance_to_point(&point.position).abs() < tolerance.distance() {
                    intersections.push(t);
                }
            }
        }

        intersections
    }

    fn project_point(&self, point: &Point3, tolerance: Tolerance) -> Vec<(f64, Point3)> {
        if let Ok((t, proj_point)) = self.closest_point(point, tolerance) {
            vec![(t, proj_point)]
        } else {
            vec![]
        }
    }

    fn offset(&self, distance: f64, _normal: &Vector3) -> MathResult<Box<dyn Curve>> {
        // Ellipse offset is complex - return NURBS approximation
        let nurbs = self.to_nurbs();
        nurbs.offset(distance, _normal)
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
        let my_t = if at_end { 1.0 } else { 0.0 };
        let other_t = if at_end { 0.0 } else { 1.0 };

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

    fn intersect_curve(&self, other: &dyn Curve, tolerance: Tolerance) -> Vec<CurveIntersection> {
        // Per-segment intersection: build a transient Line for each
        // segment and delegate to its `intersect_curve` (Line already
        // handles Line/Arc analytically and falls back to sampling for
        // anything else). Map the per-segment parameter back to the
        // polyline's global parameter.
        let n = self.segment_count();
        let mut out = Vec::new();
        for i in 0..n {
            let seg = Line::new(self.vertices[i], self.vertices[i + 1]);
            for hit in seg.intersect_curve(other, tolerance) {
                let global_t = (i as f64 + hit.t1) / n as f64;
                out.push(CurveIntersection {
                    t1: global_t,
                    t2: hit.t2,
                    point: hit.point,
                    intersection_type: hit.intersection_type,
                });
            }
        }
        out
    }

    fn intersect_plane(
        &self,
        plane: &crate::primitives::surface::Plane,
        tolerance: Tolerance,
    ) -> Vec<f64> {
        let n = self.segment_count();
        let mut out = Vec::new();
        for i in 0..n {
            let seg = Line::new(self.vertices[i], self.vertices[i + 1]);
            for hit in seg.intersect_plane(plane, tolerance) {
                out.push((i as f64 + hit) / n as f64);
            }
        }
        out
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
