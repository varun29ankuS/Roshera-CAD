//! Face representation for B-Rep topology.
//!
//! Features:
//! - Trimmed NURBS surface support
//! - Multiple trim curves with arbitrary topologies
//! - UV-space analysis and tessellation
//! - G1/G2 continuity across face boundaries
//! - Face-face intersection
//! - Adaptive meshing driven by curvature
//! - Face splitting and merging
//!
//! Indexed access into loop/edge enumeration arrays is the canonical idiom
//! for face traversal — all `arr[i]` sites use indices bounded by topology
//! length. Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::{bbox::BBox, consts, MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::{CurveId, CurveStore},
    edge::{EdgeId, EdgeStore},
    r#loop::{LoopId, LoopStore},
    surface::{Surface, SurfaceId, SurfaceStore, SurfaceType},
    vertex::VertexStore,
};
use dashmap::DashMap;
use std::collections::HashMap;

/// Face ID type
pub type FaceId = u32;

/// Invalid face ID constant
pub const INVALID_FACE_ID: FaceId = u32::MAX;

/// Face orientation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaceOrientation {
    /// Normal points outward (default)
    Forward,
    /// Normal points inward (flipped)
    Backward,
}

impl FaceOrientation {
    /// Check if orientation is forward
    #[inline(always)]
    pub fn is_forward(&self) -> bool {
        matches!(self, FaceOrientation::Forward)
    }

    /// Get sign multiplier
    #[inline(always)]
    pub fn sign(&self) -> f64 {
        match self {
            FaceOrientation::Forward => 1.0,
            FaceOrientation::Backward => -1.0,
        }
    }

    /// Flip orientation
    #[inline(always)]
    pub fn flipped(&self) -> Self {
        match self {
            FaceOrientation::Forward => FaceOrientation::Backward,
            FaceOrientation::Backward => FaceOrientation::Forward,
        }
    }
}

/// Trim curve in UV space
#[derive(Debug, Clone)]
pub struct TrimCurve {
    /// 3D curve ID
    pub curve_3d: Option<CurveId>,
    /// 2D curve in UV space
    pub curve_2d: CurveId,
    /// Start parameter
    pub t_start: f64,
    /// End parameter
    pub t_end: f64,
    /// Sense (forward/backward)
    pub sense: bool,
}

/// Face material properties
#[derive(Debug, Clone)]
pub struct FaceMaterial {
    /// Material ID
    pub id: u32,
    /// Surface roughness
    pub roughness: f32,
    /// Reflectivity
    pub reflectivity: f32,
    /// Custom properties
    pub properties: HashMap<String, f64>,
}

/// Face attributes
#[derive(Debug, Clone)]
pub struct FaceAttributes {
    /// Face color (RGBA)
    pub color: Option<[f32; 4]>,
    /// Material properties
    pub material: Option<FaceMaterial>,
    /// Layer ID
    pub layer: Option<u32>,
    /// Selection state
    pub selected: bool,
    /// Visibility
    pub visible: bool,
    /// User data
    pub user_data: Option<Vec<u8>>,
}

impl Default for FaceAttributes {
    #[inline(always)]
    fn default() -> Self {
        Self {
            color: None,
            material: None,
            layer: None,
            selected: false,
            visible: true,
            user_data: None,
        }
    }
}

// Const default for maximum speed
const DEFAULT_FACE_ATTRIBUTES: FaceAttributes = FaceAttributes {
    color: None,
    material: None,
    layer: None,
    selected: false,
    visible: true,
    user_data: None,
};

/// Face tessellation parameters
#[derive(Debug, Clone)]
pub struct TessellationParams {
    /// Maximum edge length
    pub max_edge_length: f64,
    /// Maximum angle between normals (radians)
    pub max_normal_angle: f64,
    /// Minimum number of segments per edge
    pub min_segments: u32,
    /// Maximum recursion depth
    pub max_depth: u32,
    /// UV space tolerance
    pub uv_tolerance: f64,
}

impl Default for TessellationParams {
    fn default() -> Self {
        Self {
            max_edge_length: 1.0,
            max_normal_angle: 0.1,
            min_segments: 1,
            max_depth: 10,
            uv_tolerance: 0.001,
        }
    }
}

/// Face statistics
#[derive(Debug, Clone)]
pub struct FaceStats {
    /// Surface area
    pub area: f64,
    /// Perimeter length
    pub perimeter: f64,
    /// Bounding box min
    pub bbox_min: Point3,
    /// Bounding box max
    pub bbox_max: Point3,
    /// Centroid
    pub centroid: Point3,
    /// Number of trim curves
    pub trim_count: usize,
    /// Planarity measure (0 = planar, 1 = highly curved)
    pub planarity: f64,
    /// Maximum curvature
    pub max_curvature: f64,
}

/// Face representation
#[derive(Debug, Clone)]
pub struct Face {
    /// Unique identifier
    pub id: FaceId,
    /// Reference to underlying surface
    pub surface_id: SurfaceId,
    /// Outer boundary loop
    pub outer_loop: LoopId,
    /// Inner loops (holes)
    pub inner_loops: Vec<LoopId>,
    /// Face orientation relative to surface
    pub orientation: FaceOrientation,
    /// Trim curves in UV space
    pub trim_curves: Vec<TrimCurve>,
    /// UV bounds [u_min, u_max, v_min, v_max]
    pub uv_bounds: [f64; 4],
    /// Whether [`Face::uv_bounds`] was ever set from a real measurement of
    /// this face's parametric domain, as opposed to carrying the `[0, 1]²`
    /// placeholder [`Face::new`] writes.
    ///
    /// `Face::new` cannot know the domain — it is handed an id, a surface and
    /// a loop, and the domain is a property of the loop's geometry projected
    /// onto the surface. Every caller that *does* know it (an analytic
    /// primitive builder, a re-parameterised surface swap, the boolean's
    /// loop-projection measurement) announces that by going through
    /// [`Face::set_uv_bounds`], which is the only thing that flips this flag.
    ///
    /// Consumers that read `uv_bounds` as "the face's parametric domain" —
    /// the curved-surface area quadrature, the parametric-midpoint normal and
    /// curvature probes — must refuse rather than report a number derived
    /// from the placeholder. Read it through [`Face::measured_uv_bounds`].
    uv_bounds_measured: bool,
    /// Face attributes
    pub attributes: FaceAttributes,
    /// Adjacent faces (for G1/G2 continuity)
    pub adjacent_faces: HashMap<EdgeId, FaceId>,
    /// Cached statistics
    cached_stats: Option<FaceStats>,
    /// Face tolerance (typically 1e-6 to 1e-10)
    pub tolerance: f64,
}

impl Face {
    /// Create new face with MAXIMUM SPEED - minimal allocations
    #[inline(always)]
    pub fn new(
        id: FaceId,
        surface_id: SurfaceId,
        outer_loop: LoopId,
        orientation: FaceOrientation,
    ) -> Self {
        Self {
            id,
            surface_id,
            outer_loop,
            inner_loops: Vec::new(), // Unfortunately needed for struct
            orientation,
            trim_curves: Vec::new(), // Unfortunately needed for struct
            uv_bounds: [0.0, 1.0, 0.0, 1.0],
            // A placeholder, not a measurement — see `uv_bounds_measured`.
            uv_bounds_measured: false,
            attributes: DEFAULT_FACE_ATTRIBUTES,
            adjacent_faces: HashMap::new(), // Unfortunately needed for struct
            cached_stats: None,
            tolerance: 1e-6, // Default CAD tolerance
        }
    }

    /// Create face with capacity for inner loops
    pub fn with_capacity(
        id: FaceId,
        surface_id: SurfaceId,
        outer_loop: LoopId,
        orientation: FaceOrientation,
        inner_capacity: usize,
    ) -> Self {
        let mut face = Self::new(id, surface_id, outer_loop, orientation);
        face.inner_loops.reserve(inner_capacity);
        face
    }

    /// Set tolerance for this face
    #[inline(always)]
    pub fn set_tolerance(&mut self, tolerance: f64) {
        self.tolerance = tolerance;
    }

    /// Get tolerance for this face
    #[inline(always)]
    pub fn get_tolerance(&self) -> f64 {
        self.tolerance
    }

    /// Add inner loop (hole)
    #[inline]
    pub fn add_inner_loop(&mut self, loop_id: LoopId) {
        self.inner_loops.push(loop_id);
        self.invalidate_cache();
    }

    /// Add trim curve
    pub fn add_trim_curve(&mut self, trim: TrimCurve) {
        self.trim_curves.push(trim);
        self.invalidate_cache();
    }

    /// Set UV bounds, recording that they are a measurement of this face's
    /// real parametric domain rather than the `Face::new` placeholder.
    ///
    /// Only call this with bounds that were actually derived from the face's
    /// geometry (its boundary loops projected to `(u, v)`, or the supporting
    /// surface's own declared domain when the face provably covers all of it).
    /// Passing a guess here is what [`Face::measured_uv_bounds`] exists to
    /// prevent.
    pub fn set_uv_bounds(&mut self, u_min: f64, u_max: f64, v_min: f64, v_max: f64) {
        self.uv_bounds = [u_min, u_max, v_min, v_max];
        self.uv_bounds_measured = true;
        self.invalidate_cache();
    }

    /// This face's parametric domain, or `None` when nobody ever measured it.
    ///
    /// `None` means the `uv_bounds` field is still the `[0, 1]²` placeholder
    /// from [`Face::new`]: on a curved surface that is not a small error but a
    /// different region of parameter space entirely (one radian by one
    /// millimetre of a cylinder that spans 2π by its full height). Callers
    /// that treat `uv_bounds` as the domain must refuse on `None` instead of
    /// integrating, sampling or reporting over the placeholder.
    #[inline]
    pub fn measured_uv_bounds(&self) -> Option<[f64; 4]> {
        if self.uv_bounds_measured {
            Some(self.uv_bounds)
        } else {
            None
        }
    }

    /// Whether [`Face::uv_bounds`] is a measurement of this face's domain.
    #[inline]
    pub fn uv_bounds_are_measured(&self) -> bool {
        self.uv_bounds_measured
    }

    /// Can a quantity that depends on this face's parametric domain be
    /// reported at all?
    ///
    /// True when the domain was measured, and true for a planar face — not
    /// because planes are privileged, but because the quantities this gate
    /// guards are the *same at every point* of a plane: its outward normal,
    /// its principal curvatures (both zero), and its area, whose planar branch
    /// works from the boundary loop and never touches `uv_bounds` at all. The
    /// placeholder is not feeding those answers, so there is nothing to
    /// misreport.
    ///
    /// The argument is about position-independence, not about surface type. It
    /// does not extend to a cylinder, whose curvature is constant but whose
    /// normal sweeps the full 2π and whose area IS the domain. **It also does
    /// not extend to a representative POINT on the face** — a point is
    /// position-dependent by definition, and the plane's own `(0.5, 0.5)` is a
    /// spot in the carrier plane's frame that a trimmed fragment need not even
    /// contain. Callers wanting a point must require
    /// [`Face::measured_uv_bounds`] instead, or take an anchor measured from
    /// the boundary.
    ///
    /// False means the kernel does not know where on the surface this face is,
    /// and the agent-facing layers must say so rather than answer from
    /// `[0, 1]²`.
    pub fn domain_is_known(&self, surface_store: &SurfaceStore) -> bool {
        if self.uv_bounds_measured {
            return true;
        }
        surface_store
            .get(self.surface_id)
            .map(|s| matches!(s.surface_type(), SurfaceType::Plane))
            .unwrap_or(false)
    }

    /// The `(u, v)` at which a *position-dependent* quantity — an outward
    /// normal, a principal curvature, a representative point — may honestly
    /// be probed on this face; `None` when no such point is known.
    ///
    /// With measured bounds this is their centre, which is what every caller
    /// already documents itself as sampling ("the face's parameter-domain
    /// centre"). Without them, `(0.5, 0.5)` is not the centre of anything —
    /// it is the middle of the placeholder — so the probe refuses, except in
    /// the position-independent case described on [`Face::domain_is_known`].
    pub fn probe_uv(&self, surface_store: &SurfaceStore) -> Option<(f64, f64)> {
        if !self.domain_is_known(surface_store) {
            return None;
        }
        let [u0, u1, v0, v1] = self.uv_bounds;
        Some((0.5 * (u0 + u1), 0.5 * (v0 + v1)))
    }

    /// Add adjacent face
    #[inline]
    pub fn add_adjacent(&mut self, edge_id: EdgeId, face_id: FaceId) {
        self.adjacent_faces.insert(edge_id, face_id);
    }

    /// Invalidate cached data
    #[inline]
    fn invalidate_cache(&mut self) {
        self.cached_stats = None;
    }

    /// Get all loops (outer + inner)
    pub fn all_loops(&self) -> Vec<LoopId> {
        let mut loops = Vec::with_capacity(1 + self.inner_loops.len());
        loops.push(self.outer_loop);
        loops.extend(&self.inner_loops);
        loops
    }

    /// Check if face has holes
    #[inline(always)]
    pub fn has_holes(&self) -> bool {
        !self.inner_loops.is_empty()
    }

    /// Check if face is trimmed
    #[inline(always)]
    pub fn is_trimmed(&self) -> bool {
        !self.trim_curves.is_empty()
    }

    /// Check if this face is geometrically degenerate.
    ///
    /// A face is reported as degenerate when any of the following hold:
    /// - The outer loop is missing or one of its referenced edges/vertices
    ///   cannot be resolved (structural degeneracy).
    /// - The outer loop has fewer than 3 *distinct* vertex positions under
    ///   `tolerance.distance()` (consecutive duplicates and the wrap-around
    ///   pair are collapsed before the count).
    /// - The boundary's signed planar area, computed via Newell's method,
    ///   is at or below `tolerance.distance().powi(2)` — this catches
    ///   collinear vertices and otherwise "thin" sliver loops while
    ///   matching the squared-length scale that `Tolerance::distance()`
    ///   already uses elsewhere in the kernel.
    ///
    /// Inner loops are intentionally not validated here: they are bounded
    /// by the outer loop, and a face whose outer boundary is sound but
    /// whose inner loops are degenerate is a separate validation concern.
    /// Run loop-level validation through `LoopStore` if hole geometry
    /// must also be checked.
    pub fn is_degenerate(
        &self,
        loop_store: &LoopStore,
        edge_store: &EdgeStore,
        vertex_store: &VertexStore,
        tolerance: Tolerance,
    ) -> bool {
        let outer_loop = match loop_store.get(self.outer_loop) {
            Some(l) => l,
            None => return true,
        };

        let vertex_ids = match outer_loop.vertices_cached(edge_store) {
            Ok(v) => v,
            Err(_) => return true,
        };

        if vertex_ids.len() < 3 {
            return true;
        }

        let tol = tolerance.distance();
        let tol_sq = tol * tol;

        // Resolve vertex positions and collapse consecutive duplicates.
        let mut positions: Vec<Point3> = Vec::with_capacity(vertex_ids.len());
        for vid in &vertex_ids {
            let v = match vertex_store.get(*vid) {
                Some(v) => v,
                None => return true,
            };
            let p = Vector3::new(v.position[0], v.position[1], v.position[2]);
            if let Some(last) = positions.last() {
                if (*last - p).magnitude_squared() <= tol_sq {
                    continue;
                }
            }
            positions.push(p);
        }

        // Collapse the wrap-around duplicate (loops are closed by
        // construction; the last cached vertex may equal the first).
        if positions.len() > 1 {
            // Indexing by len()-1 is bounded by the explicit len() > 1 guard
            // immediately above and never panics.
            let first = positions[0];
            let last = positions[positions.len() - 1];
            if (first - last).magnitude_squared() <= tol_sq {
                positions.pop();
            }
        }

        if positions.len() < 3 {
            return true;
        }

        // Newell's formula for the planar projected area of a polygon in
        // 3D: A = 0.5 * |Σ_i (P_i × P_{i+1})|. This is exact for planar
        // polygons and yields a near-zero magnitude for collinear or
        // sliver loops regardless of the loop's plane orientation.
        let n = positions.len();
        let mut area_vec = Vector3::new(0.0, 0.0, 0.0);
        for i in 0..n {
            let p0 = positions[i];
            let p1 = positions[(i + 1) % n];
            area_vec = area_vec + p0.cross(&p1);
        }
        let area = 0.5 * area_vec.magnitude();

        area <= tol_sq
    }

    /// Get normal at UV point (oriented)
    #[inline]
    pub fn normal_at(&self, u: f64, v: f64, surface_store: &SurfaceStore) -> MathResult<Vector3> {
        let surface = surface_store
            .get(self.surface_id)
            .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;

        let normal = surface.normal_at(u, v)?;
        Ok(normal * self.orientation.sign())
    }

    /// Evaluate point on face
    #[inline]
    pub fn point_at(&self, u: f64, v: f64, surface_store: &SurfaceStore) -> MathResult<Point3> {
        let surface = surface_store
            .get(self.surface_id)
            .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;

        surface.point_at(u, v)
    }

    /// Get first derivative at UV point
    pub fn derivatives_at(
        &self,
        u: f64,
        v: f64,
        surface_store: &SurfaceStore,
    ) -> MathResult<(Vector3, Vector3)> {
        let surface = surface_store
            .get(self.surface_id)
            .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;

        surface.derivatives_at(u, v)
    }

    /// Check if UV point is inside face boundaries (optimized)
    ///
    /// ⚠ The general branch below tests `(u, v, 0)` against the outer loop's
    /// WORLD-space vertices — parametric coordinates against millimetres. It is
    /// survivable only via the `edges.len() == 4` fast path, which answers from
    /// `uv_bounds` alone and is right for the analytic primitives. The curved
    /// area quadrature no longer uses this (see `UvTrimMask`); the remaining
    /// callers — `Face::tessellate` (no production caller) and
    /// `Face::contains_point`, which IS live at
    /// `operations::project::point_in_face_bounds` — still carry the defect.
    /// Fixing it is a separate change with its own blast radius.
    pub fn contains_uv_point(
        &self,
        u: f64,
        v: f64,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        _curve_store: &CurveStore,
    ) -> MathResult<bool> {
        // Quick bounds check
        if u < self.uv_bounds[0]
            || u > self.uv_bounds[1]
            || v < self.uv_bounds[2]
            || v > self.uv_bounds[3]
        {
            return Ok(false);
        }

        // Fast path for simple rectangular faces (common in tests)
        let outer_loop = loop_store
            .get(self.outer_loop)
            .ok_or(MathError::InvalidParameter(
                "Outer loop not found".to_string(),
            ))?;

        if outer_loop.edges.len() == 4 && self.inner_loops.is_empty() && self.trim_curves.is_empty()
        {
            // Simple axis-aligned rectangle - just check bounds
            return Ok(u >= self.uv_bounds[0]
                && u <= self.uv_bounds[1]
                && v >= self.uv_bounds[2]
                && v <= self.uv_bounds[3]);
        }

        // Trim-curve point-in-region tests are handled by the general
        // 3D loop containment check below; the dedicated 2D parametric
        // path is reserved for surface types where parametric containment
        // is faster than 3D and is gated above on axis-aligned bounds.

        // General case - use full 3D test
        let test_point = Point3::new(u, v, 0.0);
        let normal = Vector3::Z;

        let in_outer = outer_loop.contains_point(&test_point, &normal, vertex_store, edge_store)?;
        if !in_outer {
            return Ok(false);
        }

        // Check inner loops
        for &inner_id in &self.inner_loops {
            let inner_loop = loop_store.get(inner_id).ok_or(MathError::InvalidParameter(
                "Inner loop not found".to_string(),
            ))?;

            if inner_loop.contains_point(&test_point, &normal, vertex_store, edge_store)? {
                return Ok(false);
            }
        }

        Ok(true)
    }

    /// Compute face statistics (cached)
    #[allow(clippy::expect_used)] // cached_stats populated immediately above when None
    pub fn compute_stats(
        &mut self,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        surface_store: &SurfaceStore,
    ) -> MathResult<&FaceStats> {
        if self.cached_stats.is_none() {
            // Get surface
            let surface = surface_store
                .get(self.surface_id)
                .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;
            let is_planar = matches!(surface.surface_type(), SurfaceType::Plane);

            // Compute area (using parametric integration for accuracy)
            let area = self.compute_surface_area(
                loop_store,
                vertex_store,
                edge_store,
                curve_store,
                surface_store,
            )?;

            // For planar faces we will reuse the per-loop centroid as the
            // face centroid below, so the loop must compute its centroid
            // in the face's plane (the loop caches its result on first
            // call). For curved faces the perimeter is the only thing we
            // read, and that's normal-independent — `Vector3::Z` is fine.
            let loop_normal = if is_planar {
                self.normal_at(0.5, 0.5, surface_store)?
            } else {
                Vector3::Z
            };

            // Compute perimeter
            let mut perimeter = 0.0;
            for &loop_id in &self.all_loops() {
                if let Some(loop_) = loop_store.get_mut(loop_id) {
                    let stats =
                        loop_.compute_stats(vertex_store, edge_store, curve_store, &loop_normal)?;
                    perimeter += stats.perimeter;
                }
            }

            // Compute bounding box and centroid
            let (bbox_min, bbox_max, mut centroid) = self.compute_bbox_and_centroid(
                surface_store,
                100, // Sample points
            )?;

            // Centroid override for planar faces. The surface-sampling
            // centroid in `compute_bbox_and_centroid` is biased: a Plane
            // surface uses uv_bounds = [0, 1]² with unit-length u/v axes
            // and an origin at the face's "lower-left" corner, so the
            // sampling grid only covers a fixed 1×1 patch in world space
            // independent of the face's actual extent. The result is a
            // centroid biased by (+0.5, +0.5) along the face-local axes
            // for any face larger than a unit square — wrong by enough
            // to throw the solid's centre of mass off-axis and break
            // every downstream inertia / OBB calculation.
            //
            // The outer loop's polygon centroid (and any inner-loop
            // hole centroids) define the planar face centroid exactly:
            //
            //   c = (A_outer · c_outer − Σ A_i · c_i) / (A_outer − Σ A_i)
            //
            // `Loop::compute_stats` already projects vertices onto the
            // dominant-normal coordinate plane, runs the shoelace
            // centroid formula, and lifts the answer back to 3D, so we
            // just composite its results.
            if is_planar {
                let mut weighted = Vector3::ZERO;
                let mut signed_area = 0.0;
                if let Some(outer) = loop_store.get_mut(self.outer_loop) {
                    let outer_stats =
                        outer.compute_stats(vertex_store, edge_store, curve_store, &loop_normal)?;
                    signed_area += outer_stats.area;
                    weighted += outer_stats.centroid.to_vec() * outer_stats.area;
                }
                for &inner_id in &self.inner_loops {
                    if let Some(inner) = loop_store.get_mut(inner_id) {
                        let inner_stats = inner.compute_stats(
                            vertex_store,
                            edge_store,
                            curve_store,
                            &loop_normal,
                        )?;
                        signed_area -= inner_stats.area;
                        weighted -= inner_stats.centroid.to_vec() * inner_stats.area;
                    }
                }
                if signed_area.abs() > consts::EPSILON {
                    centroid = Point3::from(weighted / signed_area);
                }
            }

            // Compute planarity and curvature
            let (planarity, max_curvature) = self.compute_shape_metrics(
                surface_store,
                50, // Sample points
            )?;

            self.cached_stats = Some(FaceStats {
                area,
                perimeter,
                bbox_min,
                bbox_max,
                centroid,
                trim_count: self.trim_curves.len(),
                planarity,
                max_curvature,
            });
        }

        Ok(self
            .cached_stats
            .as_ref()
            .expect("cached_stats populated above when None"))
    }

    /// Conservative axis-aligned bounding box for this face, used as the
    /// broad-phase key in [`crate::spatial::SpatialIndex`] (boolean face-
    /// pair pruning, edge proximity queries, datum-anchor lookups).
    ///
    /// Computed as the union of:
    ///
    /// 1. **Loop vertex positions** — exact for planar faces (the face
    ///    is the planar polygon bounded by the loop), and a lower bound
    ///    for curved faces (vertices lie on the face boundary).
    /// 2. **UV-grid surface samples** — captures interior bulges on
    ///    curved faces (cylinder/sphere/torus/NURBS) that the loop
    ///    vertices alone would miss.
    ///
    /// The combined bbox is then inflated by a small relative + absolute
    /// margin so the filter stays conservative: a broad-phase false
    /// positive merely costs an unnecessary narrow-phase intersection
    /// test, but a false negative would silently drop a real intersection
    /// and corrupt the boolean result.
    ///
    /// Loop-vertex sampling is essential because
    /// [`Self::compute_bbox_and_centroid`] uses surface-UV sampling,
    /// which for planar faces only covers the surface's `[0,1]²` UV
    /// patch — a fixed 1×1 world-space region independent of the
    /// actual face extent. A face larger than a unit square would
    /// produce a bbox biased toward the surface origin and miss its
    /// true world bounds entirely.
    ///
    /// Returns `None` only when every loop vertex AND every UV sample
    /// fails to evaluate. Callers should treat `None` as "do not prune;
    /// fall back to brute-force inclusion" (use [`BBox::INFINITE`]).
    pub fn bbox(
        &self,
        loop_store: &LoopStore,
        edge_store: &EdgeStore,
        vertex_store: &VertexStore,
        surface_store: &SurfaceStore,
    ) -> Option<BBox> {
        let mut min = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut any_sample = false;

        // Loop-vertex sampling: walk every outer + inner loop and
        // accumulate vertex positions.
        for loop_id in self.all_loops() {
            let Some(loop_) = loop_store.get(loop_id) else {
                continue;
            };
            let Ok(vertex_ids) = loop_.vertices_cached(edge_store) else {
                continue;
            };
            for vid in vertex_ids {
                let Some(vertex) = vertex_store.get(vid) else {
                    continue;
                };
                let p = vertex.position;
                min.x = min.x.min(p[0]);
                min.y = min.y.min(p[1]);
                min.z = min.z.min(p[2]);
                max.x = max.x.max(p[0]);
                max.y = max.y.max(p[1]);
                max.z = max.z.max(p[2]);
                any_sample = true;
            }
        }

        // Surface-sample sampling: captures interior bulges on curved
        // surfaces that loop vertices alone miss (the loop sits on the
        // boundary; a hemisphere's apex is interior). Skipped for
        // planar surfaces — the loop is exact.
        let is_planar = surface_store
            .get(self.surface_id)
            .map(|s| matches!(s.surface_type(), SurfaceType::Plane))
            .unwrap_or(false);
        if !is_planar {
            if let Ok((s_min, s_max, _)) = self.compute_bbox_and_centroid(surface_store, 64) {
                if s_min.x.is_finite() && s_max.x.is_finite() {
                    min.x = min.x.min(s_min.x);
                    min.y = min.y.min(s_min.y);
                    min.z = min.z.min(s_min.z);
                    max.x = max.x.max(s_max.x);
                    max.y = max.y.max(s_max.y);
                    max.z = max.z.max(s_max.z);
                    any_sample = true;
                }
            }
        }

        if !any_sample || !min.x.is_finite() || !max.x.is_finite() {
            return None;
        }

        // 1% relative + 1e-6 absolute margin. Relative term covers
        // curved-surface sample-grid undershoot between grid points;
        // absolute term handles near-zero-extent (seam-edge) faces.
        let extent = (max - min).magnitude();
        let pad = (extent * 0.01).max(1e-6);
        Some(BBox::new_validated(min, max).expand(pad))
    }

    /// Compute accurate surface area using parametric integration.
    ///
    /// `vertex_store` is retained for the planar branch's loop statistics.
    fn compute_surface_area(
        &self,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        surface_store: &SurfaceStore,
    ) -> MathResult<f64> {
        let surface = surface_store
            .get(self.surface_id)
            .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;

        // For planar surfaces, use projected area
        if matches!(surface.surface_type(), SurfaceType::Plane) {
            // Fast path for simple rectangular faces (common case in tests)
            let outer_loop = loop_store
                .get(self.outer_loop)
                .ok_or(MathError::InvalidParameter(
                    "Outer loop not found".to_string(),
                ))?;

            if outer_loop.edges.len() == 4 && self.inner_loops.is_empty() {
                // Simple rectangle - use shoelace formula directly (much faster)
                let vertices = outer_loop.vertices_cached(edge_store)?;
                if vertices.len() == 4 {
                    // The shoelace formula is two-dimensional; we must
                    // project the loop's 3D vertices onto a coordinate
                    // plane that the face is NOT parallel to, otherwise
                    // every signed contribution collapses to zero. Pick
                    // the projection plane whose normal axis is closest
                    // to the face's surface normal — this is the
                    // standard "drop the dominant component" trick that
                    // preserves area exactly for any axis-aligned planar
                    // face and is the same convention used by
                    // `Loop::compute_area_and_centroid` for the slow
                    // path. Projecting along the dominant normal axis
                    // contracts no in-plane direction, so the planar
                    // area is preserved without rescaling.
                    let normal = self.normal_at(0.5, 0.5, surface_store)?;
                    let abs_normal = normal.abs();
                    let (u_idx, v_idx) =
                        if abs_normal.x >= abs_normal.y && abs_normal.x >= abs_normal.z {
                            (1, 2) // X-dominant normal → project to YZ
                        } else if abs_normal.y >= abs_normal.z {
                            (0, 2) // Y-dominant normal → project to XZ
                        } else {
                            (0, 1) // Z-dominant normal → project to XY
                        };

                    let mut area = 0.0;
                    for i in 0..4 {
                        // `vertices` comes from the outer loop's cached vertex list;
                        // VertexStore invariant: every vertex referenced by an edge
                        // must exist in the store. If either lookup fails we cannot
                        // compute a meaningful area, so return an InvalidParameter
                        // error rather than panicking.
                        let v1 = vertex_store.get(vertices[i]).ok_or_else(|| {
                            MathError::InvalidParameter(format!(
                                "rectangular face vertex {} missing from store",
                                vertices[i]
                            ))
                        })?;
                        let v2 = vertex_store.get(vertices[(i + 1) % 4]).ok_or_else(|| {
                            MathError::InvalidParameter(format!(
                                "rectangular face vertex {} missing from store",
                                vertices[(i + 1) % 4]
                            ))
                        })?;
                        area += v1.position[u_idx] * v2.position[v_idx]
                            - v2.position[u_idx] * v1.position[v_idx];
                    }
                    return Ok(area.abs() / 2.0);
                }
            }

            // General case - use full computation
            let normal = self.normal_at(0.5, 0.5, surface_store)?;
            let outer_loop =
                loop_store
                    .get_mut(self.outer_loop)
                    .ok_or(MathError::InvalidParameter(
                        "Outer loop not found".to_string(),
                    ))?;

            let mut total_area = outer_loop
                .compute_stats(vertex_store, edge_store, curve_store, &normal)?
                .area;

            // Subtract inner loop areas
            for &inner_id in &self.inner_loops {
                if let Some(inner_loop) = loop_store.get_mut(inner_id) {
                    let inner_area = inner_loop
                        .compute_stats(vertex_store, edge_store, curve_store, &normal)?
                        .area;
                    total_area -= inner_area;
                }
            }

            Ok(total_area)
        } else {
            // For curved surfaces, integrate ‖S_u × S_v‖ over the trimmed
            // (u, v) domain using a 3-point Gauss-Legendre composite rule
            // over a 20×20 cell grid. Gauss-Legendre is degree-5 exact per
            // cell which is substantially tighter than midpoint Riemann
            // for the smooth surface metric we evaluate; the 20×20 outer
            // grid lets us preserve the trim-mask resolution from the
            // earlier midpoint version while getting near-spectral
            // convergence inside untrimmed cells.
            //
            // NOTE ON THE DOMAIN. This integral is only as true as
            // `uv_bounds`. A face whose domain was never measured still
            // returns a number here — the internal consumers of
            // `compute_stats` (shell volume by divergence, face fingerprints,
            // small-face simplification) have always read it as a size signal
            // and refusing would fail their whole shell over one face. The
            // AGENT-facing paths refuse instead: see `Face::domain_is_known`
            // and its callers in `readable::query` and `queries::measure`.
            const GL3_NODES: [f64; 3] = [-0.7745966692414834, 0.0, 0.7745966692414834];
            const GL3_WEIGHTS: [f64; 3] =
                [0.5555555555555556, 0.8888888888888888, 0.5555555555555556];

            let n_u = 20;
            let n_v = 20;
            let du = (self.uv_bounds[1] - self.uv_bounds[0]) / n_u as f64;
            let dv = (self.uv_bounds[3] - self.uv_bounds[2]) / n_v as f64;
            let half_du = 0.5 * du;
            let half_dv = 0.5 * dv;

            let mut area = 0.0;

            // The trim mask, in the SAME space the integral runs in.
            //
            // `contains_uv_point`'s general path builds a test point
            // `(u, v, 0)` and asks the outer loop — whose vertices are WORLD
            // xyz — whether it contains it. On a plane with the identity-ish
            // `[0, 1]²` frame that comparison is merely optimistic; on a
            // cylinder it compares radians against millimetres, and every
            // cell of a re-trimmed bore wall is rejected. The face then
            // integrates to exactly 0.0 and reports it as an area. Its
            // `edges.len() == 4` fast path is what has been hiding this: it
            // answers from `uv_bounds` alone and is correct for the analytic
            // primitives, whose laterals are four-edge rectangles in `(u, v)`
            // — but a boolean splits those arcs, and an 8-edge fragment of the
            // very same rectangle falls through to the broken branch.
            //
            // So project the loops to `(u, v)` — the projection the
            // tessellator already trusts, at the same sampling the boolean's
            // domain measurement used, so bounds and mask cannot disagree —
            // and decide there. `contains_uv_point` itself is deliberately
            // untouched: its other callers (`Face::tessellate`,
            // `Face::contains_point`) inherit the same defect and are a
            // separate change with a separate blast radius.
            let uv_mask = UvTrimMask::build(self, loop_store, edge_store, curve_store, surface)
                .ok_or_else(|| {
                    MathError::InvalidParameter(format!(
                        "face {} declares an inner loop that does not project to a \
                         (u, v) boundary; its trimmed area cannot be integrated \
                         without silently ignoring the hole",
                        self.id
                    ))
                })?;

            for i in 0..n_u {
                for j in 0..n_v {
                    let u_mid = self.uv_bounds[0] + (i as f64 + 0.5) * du;
                    let v_mid = self.uv_bounds[2] + (j as f64 + 0.5) * dv;

                    // Cheap trim mask at the cell centre; cells outside
                    // the trim contribute zero. Fully sub-cell-accurate
                    // trimming would require boundary subdivision; this
                    // matches the prior fidelity at the boundary while
                    // keeping interior cells exact to GL3.
                    if !uv_mask.contains(u_mid, v_mid) {
                        continue;
                    }

                    for (a_idx, &a) in GL3_NODES.iter().enumerate() {
                        for (b_idx, &b) in GL3_NODES.iter().enumerate() {
                            let u = u_mid + a * half_du;
                            let v = v_mid + b * half_dv;
                            let (du_vec, dv_vec) = surface.derivatives_at(u, v)?;
                            let cross = du_vec.cross(&dv_vec);
                            area += GL3_WEIGHTS[a_idx]
                                * GL3_WEIGHTS[b_idx]
                                * cross.magnitude()
                                * half_du
                                * half_dv;
                        }
                    }
                }
            }

            Ok(area)
        }
    }

    /// Compute bounding box and centroid
    fn compute_bbox_and_centroid(
        &self,
        surface_store: &SurfaceStore,
        samples: usize,
    ) -> MathResult<(Point3, Point3, Point3)> {
        let mut min = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut sum = Vector3::ZERO;
        let mut count = 0;

        let n = (samples as f64).sqrt() as usize;
        let du = (self.uv_bounds[1] - self.uv_bounds[0]) / n as f64;
        let dv = (self.uv_bounds[3] - self.uv_bounds[2]) / n as f64;

        for i in 0..n {
            for j in 0..n {
                let u = self.uv_bounds[0] + (i as f64 + 0.5) * du;
                let v = self.uv_bounds[2] + (j as f64 + 0.5) * dv;

                if let Ok(p) = self.point_at(u, v, surface_store) {
                    min.x = min.x.min(p.x);
                    min.y = min.y.min(p.y);
                    min.z = min.z.min(p.z);

                    max.x = max.x.max(p.x);
                    max.y = max.y.max(p.y);
                    max.z = max.z.max(p.z);

                    sum += Vector3::new(p.x, p.y, p.z);
                    count += 1;
                }
            }
        }

        let centroid = if count > 0 {
            Point3::from(sum / count as f64)
        } else {
            Point3::from((min.to_vec() + max.to_vec()) * 0.5)
        };

        Ok((min, max, centroid))
    }

    /// Compute shape metrics (planarity and curvature)
    fn compute_shape_metrics(
        &self,
        surface_store: &SurfaceStore,
        samples: usize,
    ) -> MathResult<(f64, f64)> {
        let surface = surface_store
            .get(self.surface_id)
            .ok_or(MathError::InvalidParameter("Surface not found".to_string()))?;

        // For planar surfaces
        if matches!(surface.surface_type(), SurfaceType::Plane) {
            return Ok((0.0, 0.0));
        }

        let mut max_curvature: f64 = 0.0;
        let mut normal_variance = 0.0;
        let mut avg_normal = Vector3::ZERO;

        let n = (samples as f64).sqrt() as usize;
        let du = (self.uv_bounds[1] - self.uv_bounds[0]) / n as f64;
        let dv = (self.uv_bounds[3] - self.uv_bounds[2]) / n as f64;

        // First pass: compute average normal and max curvature
        for i in 0..n {
            for j in 0..n {
                let u = self.uv_bounds[0] + (i as f64 + 0.5) * du;
                let v = self.uv_bounds[2] + (j as f64 + 0.5) * dv;

                if let Ok(normal) = self.normal_at(u, v, surface_store) {
                    avg_normal += normal;

                    // Track the larger of the two principal curvature
                    // magnitudes; this captures cylinder-like cases
                    // (one principal curvature non-zero) where the
                    // Gaussian product k1·k2 vanishes but the surface
                    // still has visible curvature.
                    if let Ok((k1, k2)) = surface.principal_curvatures_at(u, v) {
                        max_curvature = max_curvature.max(k1.abs()).max(k2.abs());
                    }
                }
            }
        }

        avg_normal = avg_normal.normalize().unwrap_or(Vector3::Z);

        // Second pass: compute normal variance
        let mut count = 0;
        for i in 0..n {
            for j in 0..n {
                let u = self.uv_bounds[0] + (i as f64 + 0.5) * du;
                let v = self.uv_bounds[2] + (j as f64 + 0.5) * dv;

                if let Ok(normal) = self.normal_at(u, v, surface_store) {
                    let angle = normal.angle(&avg_normal).unwrap_or(0.0);
                    normal_variance += angle * angle;
                    count += 1;
                }
            }
        }

        let planarity = if count > 0 {
            (normal_variance / count as f64).sqrt() / consts::PI
        } else {
            0.0
        };

        Ok((planarity, max_curvature))
    }

    /// Adaptive tessellation
    pub fn tessellate(
        &self,
        params: &TessellationParams,
        surface_store: &SurfaceStore,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
    ) -> MathResult<(Vec<Point3>, Vec<Vector3>, Vec<[u32; 3]>)> {
        let mut vertices = Vec::new();
        let mut normals = Vec::new();
        let mut triangles = Vec::new();

        // Start with boundary tessellation
        let boundary_points =
            self.tessellate_boundaries(params, surface_store, loop_store, edge_store, curve_store)?;

        // Create initial triangulation
        self.tessellate_interior(
            &boundary_points,
            params,
            surface_store,
            loop_store,
            vertex_store,
            edge_store,
            curve_store,
            &mut vertices,
            &mut normals,
            &mut triangles,
        )?;

        Ok((vertices, normals, triangles))
    }

    /// Tessellate face boundaries
    fn tessellate_boundaries(
        &self,
        params: &TessellationParams,
        surface_store: &SurfaceStore,
        loop_store: &LoopStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
    ) -> MathResult<Vec<Vec<(f64, f64)>>> {
        let mut boundaries = Vec::new();

        for &loop_id in &self.all_loops() {
            if let Some(loop_) = loop_store.get(loop_id) {
                let mut loop_points = Vec::new();

                // Tessellate each edge in the loop
                for i in 0..loop_.edges.len() {
                    if let Some((edge_id, _forward)) = loop_.edge_at(i) {
                        if let Some(edge) = edge_store.get(edge_id) {
                            // Get edge tessellation
                            let edge_points = edge.tessellate(
                                curve_store,
                                Tolerance::default(),
                                params.max_normal_angle,
                            )?;

                            // Project 3D edge points to UV space via surface inverse mapping
                            if let Some(surface) = surface_store.get(self.surface_id) {
                                let tol = Tolerance::default();
                                for p in edge_points {
                                    match surface.closest_point(&p, tol) {
                                        Ok((u, v)) => loop_points.push((u, v)),
                                        Err(_) => {
                                            // Fallback: use normalized position within face UV bounds
                                            loop_points.push((p.x, p.y));
                                        }
                                    }
                                }
                            } else {
                                for p in edge_points {
                                    loop_points.push((p.x, p.y));
                                }
                            }
                        }
                    }
                }

                boundaries.push(loop_points);
            }
        }

        Ok(boundaries)
    }

    /// Tessellate face interior
    fn tessellate_interior(
        &self,
        _boundaries: &[Vec<(f64, f64)>],
        params: &TessellationParams,
        surface_store: &SurfaceStore,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        vertices: &mut Vec<Point3>,
        normals: &mut Vec<Vector3>,
        triangles: &mut Vec<[u32; 3]>,
    ) -> MathResult<()> {
        // Uniform parameter-space grid tessellation with trim masking.
        // Chosen over CDT/advancing-front because (a) it composes cleanly
        // with the trim test in `contains_uv_point` and (b) the canonical
        // tessellator in `tessellation/surface.rs` already produces
        // boundary-conforming meshes via ear-clipping for outward-facing
        // callers; this method is the per-Face fallback used when the
        // caller supplies its own boundary list and only needs interior
        // coverage. The grid spacing is driven by `params.max_edge_length`.
        let n_u =
            ((self.uv_bounds[1] - self.uv_bounds[0]) / params.max_edge_length).max(1.0) as usize;
        let n_v =
            ((self.uv_bounds[3] - self.uv_bounds[2]) / params.max_edge_length).max(1.0) as usize;

        let du = (self.uv_bounds[1] - self.uv_bounds[0]) / n_u as f64;
        let dv = (self.uv_bounds[3] - self.uv_bounds[2]) / n_v as f64;

        // Create vertex grid
        let mut grid_indices = vec![vec![None; n_v + 1]; n_u + 1];

        for i in 0..=n_u {
            for j in 0..=n_v {
                let u = self.uv_bounds[0] + i as f64 * du;
                let v = self.uv_bounds[2] + j as f64 * dv;

                if self.contains_uv_point(
                    u,
                    v,
                    loop_store,
                    vertex_store,
                    edge_store,
                    curve_store,
                )? {
                    let p = self.point_at(u, v, surface_store)?;
                    let n = self.normal_at(u, v, surface_store)?;

                    grid_indices[i][j] = Some(vertices.len() as u32);
                    vertices.push(p);
                    normals.push(n);
                }
            }
        }

        // Create triangles
        for i in 0..n_u {
            for j in 0..n_v {
                if let (Some(v00), Some(v10), Some(v01), Some(v11)) = (
                    grid_indices[i][j],
                    grid_indices[i + 1][j],
                    grid_indices[i][j + 1],
                    grid_indices[i + 1][j + 1],
                ) {
                    // First triangle
                    triangles.push([v00, v10, v11]);
                    // Second triangle
                    triangles.push([v00, v11, v01]);
                }
            }
        }

        Ok(())
    }

    /// Split face at parameter line
    pub fn split_at_u(&self, u: f64) -> (Face, Face) {
        let mut face1 = self.clone();
        let mut face2 = self.clone();

        face1.id = self.id;
        face2.id = INVALID_FACE_ID; // To be set by caller

        // Update UV bounds
        face1.uv_bounds[1] = u;
        face2.uv_bounds[0] = u;

        // Clear caches
        face1.cached_stats = None;
        face2.cached_stats = None;

        (face1, face2)
    }

    /// Check continuity with adjacent face
    pub fn check_continuity(
        &self,
        other: &Face,
        shared_edge: EdgeId,
        surface_store: &SurfaceStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        tolerance: Tolerance,
    ) -> MathResult<(bool, bool)> {
        // (G0, G1)
        // Sample points along shared edge
        let samples = 10;
        let mut g0_ok = true;
        let mut g1_ok = true;

        if let Some(edge) = edge_store.get(shared_edge) {
            for i in 0..=samples {
                let t = i as f64 / samples as f64;
                let point = edge.evaluate(t, curve_store)?;

                // Find UV coordinates on both faces via surface inverse mapping
                let surf1 = surface_store.get(self.surface_id).ok_or_else(|| {
                    MathError::InvalidParameter("Missing surface for face 1".to_string())
                })?;
                let surf2 = surface_store.get(other.surface_id).ok_or_else(|| {
                    MathError::InvalidParameter("Missing surface for face 2".to_string())
                })?;
                let (u1, v1) = surf1.closest_point(&point, tolerance)?;
                let (u2, v2) = surf2.closest_point(&point, tolerance)?;

                // Check position continuity (G0)
                let p1 = self.point_at(u1, v1, surface_store)?;
                let p2 = other.point_at(u2, v2, surface_store)?;

                if p1.distance(&p2) > tolerance.distance() {
                    g0_ok = false;
                }

                // Check tangent continuity (G1)
                let n1 = self.normal_at(u1, v1, surface_store)?;
                let n2 = other.normal_at(u2, v2, surface_store)?;

                let angle = n1.angle(&n2).unwrap_or(consts::PI);
                if angle > tolerance.angle() {
                    g1_ok = false;
                }
            }
        }

        Ok((g0_ok, g1_ok))
    }
}

// Preserve original methods for compatibility
impl Face {
    pub fn reversed(&self) -> Self {
        let mut reversed = self.clone();
        reversed.orientation = reversed.orientation.flipped();
        reversed.cached_stats = None;
        reversed
    }

    pub fn area(
        &mut self,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        surface_store: &SurfaceStore,
        _tolerance: Tolerance,
    ) -> MathResult<f64> {
        let stats = self.compute_stats(
            loop_store,
            vertex_store,
            edge_store,
            curve_store,
            surface_store,
        )?;
        Ok(stats.area)
    }

    pub fn contains_point(
        &self,
        u: f64,
        v: f64,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        _surface_store: &SurfaceStore,
    ) -> MathResult<bool> {
        self.contains_uv_point(
            u,
            v,
            loop_store,
            vertex_store,
            edge_store,
            &CurveStore::new(),
        )
    }
}

/// A face's trim boundary expressed in `(u, v)` — the space the curved-surface
/// area integral actually runs in.
///
/// **Why this exists.** [`Face::compute_surface_area`] integrates over
/// `uv_bounds` and masks each cell by asking whether its centre is inside the
/// face. The only mask available before this was [`Face::contains_uv_point`],
/// whose general branch tests the parametric point `(u, v, 0)` against the
/// outer loop's WORLD-space vertices — radians against millimetres on any
/// curved surface. It was survivable only because of a fast path keyed on
/// `outer_loop.edges.len() == 4`, which answers from `uv_bounds` alone and is
/// correct for the analytic primitives (whose laterals really are four-edge
/// rectangles in `(u, v)`). A boolean splits those arcs; an eight-edge
/// fragment of the same rectangle falls through to the broken branch, every
/// cell is rejected, and the face reports an area of exactly `0.0`.
///
/// The projection is `tessellation::surface::project_loop_uv_unwrapped` — the
/// same one the tessellator and the boolean's domain measurement use, at the
/// same sampling, so the mask and the bounds cannot disagree about where the
/// face is.
struct UvTrimMask {
    /// Every point of the face's `uv_bounds` is inside. True for an untrimmed
    /// face (seam-degenerate outer loop, e.g. a whole sphere) and for a face
    /// whose outer loop fills its own `(u, v)` bounding box with no holes —
    /// the rectangular case, which is what the old four-edge fast path was
    /// approximating structurally.
    all_inside: bool,
    /// Outer boundary in `(u, v)`, empty when `all_inside`.
    outer: Vec<(f64, f64)>,
    /// Hole boundaries in `(u, v)`, empty when `all_inside`.
    inners: Vec<HolePolygon>,
    /// The supporting surface's periods, needed at QUERY time to lift a point
    /// onto a hole's branch. `None` on a non-periodic axis.
    u_period: Option<f64>,
    v_period: Option<f64>,
}

/// A hole boundary in `(u, v)`, with the extent that bounds the search for its
/// periodic lifts.
struct HolePolygon {
    poly: Vec<(f64, f64)>,
    u_lo: f64,
    u_hi: f64,
    v_lo: f64,
    v_hi: f64,
}

impl HolePolygon {
    fn new(poly: Vec<(f64, f64)>) -> Self {
        let mut u_lo = f64::INFINITY;
        let mut u_hi = f64::NEG_INFINITY;
        let mut v_lo = f64::INFINITY;
        let mut v_hi = f64::NEG_INFINITY;
        for &(u, v) in &poly {
            u_lo = u_lo.min(u);
            u_hi = u_hi.max(u);
            v_lo = v_lo.min(v);
            v_hi = v_hi.max(v);
        }
        Self {
            poly,
            u_lo,
            u_hi,
            v_lo,
            v_hi,
        }
    }
}

impl UvTrimMask {
    /// Sampling density for the boundary projection. Matches the density the
    /// boolean's `measure_face_uv_domain` uses, deliberately: a mask built at
    /// a different density could place a cell centre on the far side of a
    /// boundary its own `uv_bounds` says is inside.
    const INTERVALS: usize = 10;

    /// `None` when the mask cannot be built soundly — see the inner-loop case
    /// in the body. The caller must then refuse the area rather than integrate
    /// over a boundary it knows is incomplete.
    fn build(
        face: &Face,
        loop_store: &LoopStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        surface: &dyn Surface,
    ) -> Option<Self> {
        use crate::tessellation::surface::project_loop_uv_unwrapped;

        let untrimmed = Self {
            all_inside: true,
            outer: Vec::new(),
            inners: Vec::new(),
            u_period: None,
            v_period: None,
        };

        let Some(outer_loop) = loop_store.get(face.outer_loop) else {
            // No resolvable boundary: the pre-existing behaviour of every
            // caller here is to treat the face as covering its bounds, and
            // there is nothing to trim against.
            return Some(untrimmed);
        };
        let outer = project_loop_uv_unwrapped(
            outer_loop,
            edge_store,
            curve_store,
            surface,
            Self::INTERVALS,
            true,
        );
        if outer.len() < 3 {
            // Seam-degenerate or empty outer loop — a sphere's single face,
            // for instance. The face IS the surface domain. Same convention as
            // `face_uv_domain_is_rectangular`.
            return Some(untrimmed);
        }

        // A CUT SYSTEM, not a boundary: every edge traversed once each way, so
        // the walk encloses nothing (a full torus's `a b a⁻¹ b⁻¹` fundamental
        // polygon). The face is the whole surface, and its `uv_bounds` — which
        // `measure_face_uv_domain` reads off the same structure — are that
        // whole domain. The mask MUST agree with the bounds it is masking, or
        // the two become independent readings free to disagree: measured, the
        // even-odd test on that self-cancelling polygon threw away 6.9% of a
        // torus (3675.7 mm² against the closed-form 3947.8).
        //
        // The domain rectangle stands in for the outer polygon rather than
        // short-circuiting to `all_inside`, so that any inner loops are still
        // subtracted from it.
        //
        // Read through `measured_uv_bounds()`, not the raw field: standing the
        // domain rectangle in for the boundary is sound only if that rectangle
        // IS the face's domain. On a face nobody measured it is the `[0, 1]²`
        // placeholder, and substituting that would mask a one-by-one patch of
        // an unrelated corner of the surface. Unmeasured, the projected polygon
        // is left to speak for itself.
        let outer = match (
            crate::tessellation::surface::loop_is_a_pure_seam_system(outer_loop),
            face.measured_uv_bounds(),
        ) {
            (true, Some([u0, u1, v0, v1])) => vec![(u0, v0), (u1, v0), (u1, v1), (u0, v1)],
            _ => outer,
        };

        // EVERY loop is projected independently, and `project_loop_uv_unwrapped`
        // starts each walk from `last: None` — so on a periodic surface each
        // loop lands on WHATEVER branch of the covering map its own first
        // sample happened to fall on. That is fine for the outer loop, which
        // DEFINES the branch (the face's `uv_bounds` were measured from this
        // same projection of it), and it is a real defect for a hole.
        //
        // Measured on a cylinder r=10 h=20 with a rectangular window cut
        // through the wall across the seam: the wall's outer loop lifts to
        // `[0, 2*pi]`, the hole to roughly `[-0.30, +0.30]`, so only the half
        // with `u >= 0` ever meets the integration grid. The face reported
        // 1231.5 mm^2 where the truth is 1207.9 — over by 25.1 mm^2, which is
        // exactly HALF the 48.8 mm^2 window. Over-reporting, through
        // `query_face` / `measure` / the claim verifier.
        //
        // Shifting each hole onto the outer loop's branch does NOT fix this,
        // and was measured before being rejected: a straddling hole's centre
        // sits at `u ~ 0`, `round((pi - 0) / 2pi) = round(0.5)` is 1 (Rust
        // rounds half away from zero), so the hole moves to `[5.98, 6.59]` and
        // loses the other half instead. No whole-period translation of a hole
        // that straddles the seam fits inside a domain that does not.
        //
        // So leave every hole on its own branch and lift the QUERY at test
        // time: a point is inside a hole if ANY of its periodic lifts lands in
        // that hole's own extent and inside its polygon. A straddling hole is
        // then subtracted on BOTH sides, and a hole that landed wholly on the
        // wrong branch — the other real case — is reached by the same lift.
        let inners: Vec<HolePolygon> = face
            .inner_loops
            .iter()
            .filter_map(|&lid| loop_store.get(lid))
            .map(|l| {
                project_loop_uv_unwrapped(
                    l,
                    edge_store,
                    curve_store,
                    surface,
                    Self::INTERVALS,
                    true,
                )
            })
            .map(HolePolygon::new)
            .collect();

        // A hole whose projection yields fewer than three points cannot be
        // subtracted, and DROPPING it is the same class of defect as the branch
        // bug above: the face integrates as though the hole were not there and
        // over-reports, with nothing said.
        //
        // Note the asymmetry with the outer loop, which is deliberate. Fewer
        // than three samples on the OUTER loop is a known, meaningful state — a
        // seam-degenerate boundary, i.e. the face covers the whole surface —
        // and it is answered above. Fewer than three on an INNER loop has no
        // such reading: a hole that bounds nothing in `(u, v)` is either a
        // degenerate loop or a projection that failed, and neither says how
        // much area to remove. So: refuse.
        if inners.iter().any(|h| h.poly.len() < 3) {
            return None;
        }

        if inners.is_empty()
            && polygon_fills_its_bbox_uv(&outer, crate::tessellation::surface::UV_RECT_FILL_SLACK)
        {
            return Some(untrimmed);
        }

        Some(Self {
            all_inside: false,
            outer,
            inners,
            u_period: surface.period_u(),
            v_period: surface.period_v(),
        })
    }

    /// Is this parameter point inside the face?
    ///
    /// The OUTER test needs no lifting: the query points come from the face's
    /// own `uv_bounds`, measured from this same projection of this same outer
    /// loop, so they are already on its branch by construction.
    ///
    /// Each HOLE is on its own branch (see `build`), so the query is lifted to
    /// every branch that overlaps that hole's extent. On a non-periodic axis
    /// `periodic_lifts` returns the point itself and this is bit-identical to a
    /// plain test.
    fn contains(&self, u: f64, v: f64) -> bool {
        if self.all_inside {
            return true;
        }
        if !point_in_polygon_uv(&self.outer, u, v) {
            return false;
        }
        !self.inners.iter().any(|h| self.hole_contains(h, u, v))
    }

    /// Does any periodic lift of `(u, v)` fall inside this hole?
    fn hole_contains(&self, hole: &HolePolygon, u: f64, v: f64) -> bool {
        use crate::tessellation::surface::periodic_lifts;
        let us = periodic_lifts(u, hole.u_lo, hole.u_hi, self.u_period);
        if us.is_empty() {
            return false;
        }
        let vs = periodic_lifts(v, hole.v_lo, hole.v_hi, self.v_period);
        for &uu in &us {
            for &vv in &vs {
                if point_in_polygon_uv(&hole.poly, uu, vv) {
                    return true;
                }
            }
        }
        false
    }
}

/// Does a `(u, v)` polygon fill its own axis-aligned bounding box?
///
/// The rectangular-domain test: a loop that encloses its whole bbox trims
/// nothing away, so every cell inside the bbox is inside the face.
fn polygon_fills_its_bbox_uv(polygon: &[(f64, f64)], slack: f64) -> bool {
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    for &(u, v) in polygon {
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        v_min = v_min.min(v);
        v_max = v_max.max(v);
    }
    let bbox_area = (u_max - u_min) * (v_max - v_min);
    // A projection that collapsed to a line or a point carries no trim
    // information, so treat it as untrimmed rather than as a boundary that
    // excludes everything. Shared noise floor - see `UV_DEGENERATE_AREA_TOL`.
    if !bbox_area.is_finite() || bbox_area <= crate::tessellation::surface::UV_DEGENERATE_AREA_TOL {
        return true;
    }
    let mut sum = 0.0;
    let n = polygon.len();
    for i in 0..n {
        let (x0, y0) = polygon[i];
        let (x1, y1) = polygon[(i + 1) % n];
        sum += x0 * y1 - x1 * y0;
    }
    (0.5 * sum).abs() >= bbox_area * (1.0 - slack)
}

/// Even-odd (crossing-number) point-in-polygon in `(u, v)`.
fn point_in_polygon_uv(polygon: &[(f64, f64)], u: f64, v: f64) -> bool {
    let n = polygon.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (ui, vi) = polygon[i];
        let (uj, vj) = polygon[j];
        // The straddle test guarantees `vj != vi`, so the division below is
        // never by zero.
        if (vi > v) != (vj > v) && u < (uj - ui) * (v - vi) / (vj - vi) + ui {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Face storage with spatial indexing
#[derive(Debug)]
pub struct FaceStore {
    /// Face data
    faces: Vec<Face>,
    /// Surface to faces mapping
    surface_to_faces: DashMap<SurfaceId, Vec<FaceId>>,
    /// Loop to faces mapping
    loop_to_faces: DashMap<LoopId, Vec<FaceId>>,
    /// Next available ID
    next_id: u32,
    /// Statistics
    pub stats: FaceStoreStats,
}

#[derive(Debug, Default, Clone)]
pub struct FaceStoreStats {
    pub total_created: u64,
    pub total_deleted: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
}

impl FaceStore {
    /// The id the next face added will get (document-stable ids: the
    /// store's allocation cursor).
    pub fn allocation_next_id(&self) -> FaceId {
        self.next_id
    }

    /// Raise the allocation cursor to `to`; never lowers it, so an id once
    /// handed out is never handed out again. Ids are positions in this
    /// store, so the gap is filled with dead slots -- exactly what a removal
    /// leaves -- and the next add lands at `to`.
    pub fn raise_allocation_next_id(&mut self, to: FaceId) {
        while self.faces.len() < to as usize {
            self.faces
                .push(Face::new(INVALID_FACE_ID, 0, 0, FaceOrientation::Forward));
        }
        self.next_id = self.next_id.max(to);
    }

    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            faces: Vec::with_capacity(capacity),
            surface_to_faces: DashMap::new(),
            loop_to_faces: DashMap::new(),
            next_id: 0,
            stats: FaceStoreStats::default(),
        }
    }

    /// Deep copy of this store for the F2-δ ModelSnapshot primitive.
    /// Two DashMap indexes are rebuilt entry-by-entry; `Face` derives
    /// `Clone`.
    pub(crate) fn deep_copy(&self) -> Self {
        let surface_to_faces = DashMap::with_capacity(self.surface_to_faces.len());
        for kv in self.surface_to_faces.iter() {
            surface_to_faces.insert(*kv.key(), kv.value().clone());
        }
        let loop_to_faces = DashMap::with_capacity(self.loop_to_faces.len());
        for kv in self.loop_to_faces.iter() {
            loop_to_faces.insert(*kv.key(), kv.value().clone());
        }
        Self {
            faces: self.faces.clone(),
            surface_to_faces,
            loop_to_faces,
            next_id: self.next_id,
            stats: self.stats.clone(),
        }
    }

    /// Add face with MAXIMUM SPEED - no DashMap operations
    #[inline(always)]
    pub fn add(&mut self, mut face: Face) -> FaceId {
        face.id = self.next_id;

        // FAST PATH: Just store face - no index updates
        // The DashMap operations were the bottleneck
        self.faces.push(face);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// Add face with full indexing (use when queries are needed)
    pub fn add_with_indexing(&mut self, mut face: Face) -> FaceId {
        face.id = self.next_id;

        // Update indices - expensive DashMap operations
        self.surface_to_faces
            .entry(face.surface_id)
            .or_default()
            .push(face.id);

        for &loop_id in &face.all_loops() {
            self.loop_to_faces.entry(loop_id).or_default().push(face.id);
        }

        self.faces.push(face);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// The single definition of "does this face id currently exist". `get`,
    /// `get_mut` and `iter` all route through this — see the parity comment
    /// on `EdgeStore::get` (Task #89) for why a second, divergent liveness
    /// check at each accessor is the bug, not the fix.
    #[inline(always)]
    pub fn is_live(&self, id: FaceId) -> bool {
        self.faces
            .get(id as usize)
            .is_some_and(|f| f.id != INVALID_FACE_ID)
    }

    #[inline(always)]
    pub fn get(&self, id: FaceId) -> Option<&Face> {
        if self.is_live(id) {
            self.faces.get(id as usize)
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn get_mut(&mut self, id: FaceId) -> Option<&mut Face> {
        if self.is_live(id) {
            self.faces.get_mut(id as usize)
        } else {
            None
        }
    }

    #[inline]
    pub fn faces_on_surface(&self, surface_id: SurfaceId) -> Vec<FaceId> {
        self.surface_to_faces
            .get(&surface_id)
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    #[inline]
    pub fn faces_with_loop(&self, loop_id: LoopId) -> Vec<FaceId> {
        self.loop_to_faces
            .get(&loop_id)
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    /// Find adjacent faces sharing an edge
    pub fn find_adjacent_faces(&self, face_id: FaceId, edge_id: EdgeId) -> Vec<FaceId> {
        let mut adjacent = Vec::new();

        if let Some(face) = self.get(face_id) {
            // Check all faces that might share this edge
            for &other_id in face.adjacent_faces.values() {
                if let Some(other) = self.get(other_id) {
                    if other.adjacent_faces.get(&edge_id) == Some(&face_id) {
                        adjacent.push(other_id);
                    }
                }
            }
        }

        adjacent
    }

    /// Number of live faces — agrees with `iter().count()` by
    /// construction (same `is_live` predicate). O(slot_count); `remove`
    /// has no double-remove guard, so a cached live counter derived
    /// from `stats.total_deleted` would silently double-decrement —
    /// not used for that reason.
    #[inline]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// True if there are no live faces.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// Backing-slot extent (includes tombstoned/removed slots). Callers
    /// that want "how many live faces" must use [`FaceStore::len`], not
    /// this — it is capacity/allocation-extent, not liveness.
    #[inline(always)]
    pub fn slot_count(&self) -> usize {
        self.faces.len()
    }

    /// Remove a face from the store
    pub fn remove(&mut self, id: FaceId) -> Option<Face> {
        let idx = id as usize;
        if idx < self.faces.len() {
            // Get the face to return it
            let face = self.faces.get(idx).cloned();

            // Mark as deleted by clearing the face data
            // We don't actually remove from Vec to preserve indices
            if let Some(ref f) = face {
                // Remove from surface index
                if let Some(mut faces) = self.surface_to_faces.get_mut(&f.surface_id) {
                    faces.retain(|&fid| fid != id);
                }

                // Remove from loop indices
                if let Some(mut faces) = self.loop_to_faces.get_mut(&f.outer_loop) {
                    faces.retain(|&fid| fid != id);
                }

                for loop_id in &f.inner_loops {
                    if let Some(mut faces) = self.loop_to_faces.get_mut(loop_id) {
                        faces.retain(|&fid| fid != id);
                    }
                }

                // Clear the face slot (mark as deleted)
                // Create a dummy face to replace it
                self.faces[idx] = Face::new(
                    INVALID_FACE_ID,
                    0, // Invalid surface
                    0, // Invalid loop
                    FaceOrientation::Forward,
                );

                self.stats.total_deleted += 1;
            }

            face
        } else {
            None
        }
    }

    /// Iterate over all faces
    pub fn iter(&self) -> impl Iterator<Item = (FaceId, &Face)> + '_ {
        self.faces
            .iter()
            .enumerate()
            .filter(move |(idx, _)| self.is_live(*idx as FaceId))
            .map(|(idx, f)| (idx as FaceId, f))
    }

    /// Set tolerance for a face
    pub fn set_tolerance(&mut self, id: FaceId, tolerance: f64) -> bool {
        let idx = id as usize;
        if idx < self.faces.len() {
            self.faces[idx].tolerance = tolerance;
            true
        } else {
            false
        }
    }
}

impl Default for FaceStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::curve::ParameterRange;
    use crate::primitives::edge::{Edge, EdgeOrientation};
    use crate::primitives::r#loop::{Loop, LoopType};

    // ----- Fixture helpers -------------------------------------------------

    /// Build a `(VertexStore, EdgeStore, LoopStore, LoopId)` tuple where the
    /// loop is a closed polyline through the supplied 3D points. Edges share
    /// curve_id = 0 (fine — `is_degenerate` only uses the vertex stream from
    /// `Loop::vertices_cached`, which never reaches into the curve store).
    fn build_polygon_loop(points: &[[f64; 3]]) -> (VertexStore, EdgeStore, LoopStore, LoopId) {
        let mut vertex_store = VertexStore::with_capacity(0);
        let mut edge_store = EdgeStore::new();
        let mut loop_store = LoopStore::new();

        let tol = 1e-9;
        let vids: Vec<_> = points
            .iter()
            .map(|p| vertex_store.add_or_find(p[0], p[1], p[2], tol))
            .collect();

        let mut loop_ = Loop::new(0, LoopType::Outer);
        let n = vids.len();
        for i in 0..n {
            let start = vids[i];
            let end = vids[(i + 1) % n];
            let edge = Edge::new(
                0,
                start,
                end,
                0,
                EdgeOrientation::Forward,
                ParameterRange::unit(),
            );
            let eid = edge_store.add(edge);
            loop_.add_edge(eid, true);
        }
        let lid = loop_store.add(loop_);
        (vertex_store, edge_store, loop_store, lid)
    }

    // ----- FaceOrientation -------------------------------------------------

    #[test]
    fn orientation_is_forward_reports_correctly() {
        assert!(FaceOrientation::Forward.is_forward());
        assert!(!FaceOrientation::Backward.is_forward());
    }

    #[test]
    fn orientation_sign_matches_direction() {
        assert_eq!(FaceOrientation::Forward.sign(), 1.0);
        assert_eq!(FaceOrientation::Backward.sign(), -1.0);
    }

    #[test]
    fn orientation_flip_is_involutive() {
        let f = FaceOrientation::Forward;
        assert_eq!(f.flipped(), FaceOrientation::Backward);
        assert_eq!(f.flipped().flipped(), f);
    }

    #[test]
    fn orientation_equality_and_hash_value() {
        // Eq + Hash derive — both variants are distinct keys.
        let mut set = std::collections::HashSet::new();
        set.insert(FaceOrientation::Forward);
        set.insert(FaceOrientation::Backward);
        set.insert(FaceOrientation::Forward); // duplicate
        assert_eq!(set.len(), 2);
    }

    // ----- Defaults --------------------------------------------------------

    #[test]
    fn face_attributes_default_is_visible_unselected_uncoloured() {
        let attr = FaceAttributes::default();
        assert!(attr.color.is_none());
        assert!(attr.material.is_none());
        assert!(attr.layer.is_none());
        assert!(!attr.selected);
        assert!(attr.visible);
        assert!(attr.user_data.is_none());
    }

    #[test]
    fn tessellation_params_default_values() {
        let p = TessellationParams::default();
        assert_eq!(p.max_edge_length, 1.0);
        assert!((p.max_normal_angle - 0.1).abs() < 1e-12);
        assert_eq!(p.min_segments, 1);
        assert_eq!(p.max_depth, 10);
        assert!((p.uv_tolerance - 0.001).abs() < 1e-12);
    }

    // ----- Face construction & state mutation ------------------------------

    #[test]
    fn new_face_is_open_untrimmed_with_default_uv_bounds() {
        let face = Face::new(0, 1, 2, FaceOrientation::Forward);
        assert_eq!(face.id, 0);
        assert_eq!(face.surface_id, 1);
        assert_eq!(face.outer_loop, 2);
        assert!(face.inner_loops.is_empty());
        assert!(!face.has_holes());
        assert!(!face.is_trimmed());
        assert!(face.adjacent_faces.is_empty());
        assert_eq!(face.uv_bounds, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(face.tolerance, 1e-6);
        assert_eq!(face.orientation, FaceOrientation::Forward);
    }

    #[test]
    fn with_capacity_does_not_break_invariants() {
        let face = Face::with_capacity(7, 1, 2, FaceOrientation::Backward, 32);
        assert_eq!(face.id, 7);
        assert_eq!(face.orientation, FaceOrientation::Backward);
        // Capacity is an allocation hint; len must still be zero.
        assert_eq!(face.inner_loops.len(), 0);
        assert!(face.inner_loops.capacity() >= 32);
    }

    #[test]
    fn set_get_tolerance_round_trip() {
        let mut face = Face::new(0, 0, 0, FaceOrientation::Forward);
        face.set_tolerance(1e-9);
        assert_eq!(face.get_tolerance(), 1e-9);
    }

    #[test]
    fn add_inner_loop_marks_face_with_holes() {
        let mut face = Face::new(0, 1, 2, FaceOrientation::Forward);
        assert!(!face.has_holes());
        face.add_inner_loop(3);
        face.add_inner_loop(4);
        assert!(face.has_holes());
        assert_eq!(face.inner_loops, vec![3, 4]);
    }

    #[test]
    fn all_loops_yields_outer_then_inner_in_order() {
        let mut face = Face::new(0, 1, 10, FaceOrientation::Forward);
        face.add_inner_loop(20);
        face.add_inner_loop(30);
        assert_eq!(face.all_loops(), vec![10, 20, 30]);
    }

    #[test]
    fn add_trim_curve_marks_face_trimmed() {
        let mut face = Face::new(0, 1, 2, FaceOrientation::Forward);
        assert!(!face.is_trimmed());
        face.add_trim_curve(TrimCurve {
            curve_3d: None,
            curve_2d: 0,
            t_start: 0.0,
            t_end: 1.0,
            sense: true,
        });
        assert!(face.is_trimmed());
        assert_eq!(face.trim_curves.len(), 1);
    }

    #[test]
    fn set_uv_bounds_writes_through() {
        let mut face = Face::new(0, 0, 0, FaceOrientation::Forward);
        face.set_uv_bounds(-1.0, 2.0, -3.0, 4.0);
        assert_eq!(face.uv_bounds, [-1.0, 2.0, -3.0, 4.0]);
    }

    #[test]
    fn add_adjacent_records_edge_to_face_mapping() {
        let mut face = Face::new(0, 0, 0, FaceOrientation::Forward);
        face.add_adjacent(42, 11);
        face.add_adjacent(43, 12);
        assert_eq!(face.adjacent_faces.get(&42), Some(&11));
        assert_eq!(face.adjacent_faces.get(&43), Some(&12));
        assert_eq!(face.adjacent_faces.len(), 2);
    }

    #[test]
    fn add_adjacent_overwrites_existing_edge_mapping() {
        let mut face = Face::new(0, 0, 0, FaceOrientation::Forward);
        face.add_adjacent(42, 11);
        face.add_adjacent(42, 99); // same edge, new neighbour
        assert_eq!(face.adjacent_faces.get(&42), Some(&99));
        assert_eq!(face.adjacent_faces.len(), 1);
    }

    #[test]
    fn reversed_flips_orientation_and_keeps_topology() {
        let mut face = Face::new(7, 1, 2, FaceOrientation::Forward);
        face.add_inner_loop(3);
        let r = face.reversed();
        assert_eq!(r.orientation, FaceOrientation::Backward);
        assert_eq!(r.id, 7);
        assert_eq!(r.surface_id, 1);
        assert_eq!(r.outer_loop, 2);
        assert_eq!(r.inner_loops, vec![3]);
    }

    #[test]
    fn reversed_twice_is_original_orientation() {
        let face = Face::new(0, 0, 0, FaceOrientation::Backward);
        assert_eq!(face.reversed().reversed().orientation, face.orientation);
    }

    // ----- is_degenerate ---------------------------------------------------

    #[test]
    fn is_degenerate_when_outer_loop_missing() {
        let vertex_store = VertexStore::with_capacity(0);
        let edge_store = EdgeStore::new();
        let loop_store = LoopStore::new();
        // outer_loop = 99 not present in store -> degenerate
        let face = Face::new(0, 0, 99, FaceOrientation::Forward);
        assert!(face.is_degenerate(
            &loop_store,
            &edge_store,
            &vertex_store,
            Tolerance::default(),
        ));
    }

    #[test]
    fn is_degenerate_when_loop_has_two_distinct_vertices() {
        // Two distinct points -> vertex_ids.len() < 3 after dedup -> degenerate.
        let (v, e, l, lid) = build_polygon_loop(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    #[test]
    fn is_degenerate_when_three_vertices_are_collinear() {
        // Three points on the X axis -> Newell area magnitude ≈ 0.
        let (v, e, l, lid) =
            build_polygon_loop(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    #[test]
    fn is_degenerate_when_three_vertices_are_a_sliver_under_tolerance() {
        // Sliver triangle: two long edges of length 10 with the apex offset
        // perpendicularly by 1e-15. Newell area = 0.5 · 10 · 1e-15 = 5e-15,
        // which sits well below the default tol² = (1e-6)² = 1e-12.
        let (v, e, l, lid) =
            build_polygon_loop(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [5.0, 1e-15, 0.0]]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    #[test]
    fn is_not_degenerate_for_unit_square() {
        let (v, e, l, lid) = build_polygon_loop(&[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(!face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    #[test]
    fn is_not_degenerate_for_tilted_planar_triangle() {
        // Plane normal not aligned with any axis — Newell handles this.
        let (v, e, l, lid) =
            build_polygon_loop(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0]]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(!face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    #[test]
    fn is_degenerate_collapses_consecutive_duplicate_vertices() {
        // Tolerance::default() distance is large enough that nearly-coincident
        // points are collapsed; the residual loop has only 2 distinct points.
        let (v, e, l, lid) =
            build_polygon_loop(&[[0.0, 0.0, 0.0], [1e-15, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        let face = Face::new(0, 0, lid, FaceOrientation::Forward);
        assert!(face.is_degenerate(&l, &e, &v, Tolerance::default()));
    }

    // ----- FaceStore CRUD --------------------------------------------------

    #[test]
    fn store_new_is_empty() {
        let store = FaceStore::new();
        assert_eq!(store.len(), 0);
        assert!(store.is_empty());
    }

    #[test]
    fn store_default_matches_new() {
        let a = FaceStore::default();
        assert!(a.is_empty());
    }

    #[test]
    fn store_with_capacity_is_empty_until_used() {
        let store = FaceStore::with_capacity(64);
        assert_eq!(store.len(), 0);
        assert!(store.is_empty());
    }

    #[test]
    fn store_add_assigns_sequential_ids() {
        let mut store = FaceStore::new();
        let a = store.add(Face::new(999, 0, 0, FaceOrientation::Forward));
        let b = store.add(Face::new(999, 0, 0, FaceOrientation::Forward));
        let c = store.add(Face::new(999, 0, 0, FaceOrientation::Forward));
        assert_eq!(a, 0);
        assert_eq!(b, 1);
        assert_eq!(c, 2);
        assert_eq!(store.len(), 3);
        assert!(!store.is_empty());
    }

    #[test]
    fn store_add_overwrites_supplied_id_with_assigned_id() {
        let mut store = FaceStore::new();
        let id = store.add(Face::new(42, 1, 2, FaceOrientation::Forward));
        let face = store.get(id).expect("face just added");
        assert_eq!(face.id, id);
        assert_ne!(face.id, 42);
    }

    #[test]
    fn store_add_increments_total_created_stat() {
        let mut store = FaceStore::new();
        store.add(Face::new(0, 0, 0, FaceOrientation::Forward));
        store.add(Face::new(0, 0, 0, FaceOrientation::Forward));
        assert_eq!(store.stats.total_created, 2);
        assert_eq!(store.stats.total_deleted, 0);
    }

    #[test]
    fn store_get_out_of_range_is_none() {
        let store = FaceStore::new();
        assert!(store.get(0).is_none());
        assert!(store.get(99).is_none());
    }

    #[test]
    fn store_get_mut_allows_field_mutation() {
        let mut store = FaceStore::new();
        let id = store.add(Face::new(0, 1, 2, FaceOrientation::Forward));
        {
            let f = store.get_mut(id).expect("face just added");
            f.attributes.selected = true;
        }
        assert!(store.get(id).expect("face").attributes.selected);
    }

    #[test]
    fn store_set_tolerance_returns_true_for_valid_id() {
        let mut store = FaceStore::new();
        let id = store.add(Face::new(0, 1, 2, FaceOrientation::Forward));
        assert!(store.set_tolerance(id, 5e-7));
        assert_eq!(store.get(id).expect("face").tolerance, 5e-7);
    }

    #[test]
    fn store_set_tolerance_returns_false_for_missing_id() {
        let mut store = FaceStore::new();
        assert!(!store.set_tolerance(99, 1e-9));
    }

    #[test]
    fn store_remove_returns_face_and_marks_slot_invalid() {
        let mut store = FaceStore::new();
        let id = store.add_with_indexing(Face::new(0, 1, 2, FaceOrientation::Forward));
        let removed = store.remove(id);
        assert!(removed.is_some());
        // Slot is replaced with a sentinel; iter() must skip it.
        assert_eq!(store.iter().count(), 0);
        assert_eq!(store.stats.total_deleted, 1);
    }

    #[test]
    fn store_remove_unknown_id_is_none() {
        let mut store = FaceStore::new();
        assert!(store.remove(99).is_none());
        assert_eq!(store.stats.total_deleted, 0);
    }

    #[test]
    fn store_remove_preserves_ids_of_other_faces() {
        let mut store = FaceStore::new();
        let a = store.add_with_indexing(Face::new(0, 1, 10, FaceOrientation::Forward));
        let b = store.add_with_indexing(Face::new(0, 1, 11, FaceOrientation::Forward));
        let c = store.add_with_indexing(Face::new(0, 1, 12, FaceOrientation::Forward));
        store.remove(b);
        // a and c keep their original ids — Vec is not compacted.
        assert_eq!(store.get(a).expect("face a").outer_loop, 10);
        assert_eq!(store.get(c).expect("face c").outer_loop, 12);
        let live: Vec<_> = store.iter().map(|(id, _)| id).collect();
        assert_eq!(live, vec![a, c]);
    }

    // ----- Surface / loop / adjacency queries ------------------------------

    #[test]
    fn faces_on_surface_finds_indexed_faces() {
        let mut store = FaceStore::new();
        let a = store.add_with_indexing(Face::new(0, 7, 1, FaceOrientation::Forward));
        let _ = store.add_with_indexing(Face::new(0, 8, 2, FaceOrientation::Forward));
        let c = store.add_with_indexing(Face::new(0, 7, 3, FaceOrientation::Forward));
        let mut hits = store.faces_on_surface(7);
        hits.sort_unstable();
        assert_eq!(hits, vec![a, c]);
    }

    #[test]
    fn faces_on_surface_is_empty_for_fast_path_adds() {
        let mut store = FaceStore::new();
        // `add` (fast path) deliberately skips index updates.
        store.add(Face::new(0, 7, 1, FaceOrientation::Forward));
        assert!(store.faces_on_surface(7).is_empty());
    }

    #[test]
    fn faces_on_surface_unknown_surface_is_empty() {
        let store = FaceStore::new();
        assert!(store.faces_on_surface(123).is_empty());
    }

    #[test]
    fn faces_with_loop_indexes_outer_and_inner_loops() {
        let mut store = FaceStore::new();
        let mut f = Face::new(0, 1, 100, FaceOrientation::Forward);
        f.add_inner_loop(200);
        f.add_inner_loop(201);
        let id = store.add_with_indexing(f);
        assert_eq!(store.faces_with_loop(100), vec![id]);
        assert_eq!(store.faces_with_loop(200), vec![id]);
        assert_eq!(store.faces_with_loop(201), vec![id]);
        assert!(store.faces_with_loop(999).is_empty());
    }

    #[test]
    fn iter_skips_removed_slots() {
        let mut store = FaceStore::new();
        let a = store.add_with_indexing(Face::new(0, 1, 10, FaceOrientation::Forward));
        let b = store.add_with_indexing(Face::new(0, 1, 11, FaceOrientation::Forward));
        let c = store.add_with_indexing(Face::new(0, 1, 12, FaceOrientation::Forward));
        store.remove(a);
        store.remove(c);
        let live: Vec<_> = store.iter().map(|(id, _)| id).collect();
        assert_eq!(live, vec![b]);
    }

    #[test]
    fn find_adjacent_faces_returns_mutually_referenced_faces() {
        let mut store = FaceStore::new();
        let mut f0 = Face::new(0, 1, 10, FaceOrientation::Forward);
        let mut f1 = Face::new(0, 1, 11, FaceOrientation::Forward);
        // Edge 50 is shared. Each face records the *neighbour* keyed by the
        // shared edge; find_adjacent_faces walks face0's neighbours and only
        // returns those whose own neighbour map points back via the same edge.
        f0.add_adjacent(50, 1);
        f1.add_adjacent(50, 0);
        let id0 = store.add_with_indexing(f0);
        let id1 = store.add_with_indexing(f1);
        assert_eq!(id0, 0);
        assert_eq!(id1, 1);
        assert_eq!(store.find_adjacent_faces(0, 50), vec![1]);
    }

    #[test]
    fn find_adjacent_faces_empty_when_no_back_reference() {
        let mut store = FaceStore::new();
        let mut f0 = Face::new(0, 1, 10, FaceOrientation::Forward);
        let f1 = Face::new(0, 1, 11, FaceOrientation::Forward);
        f0.add_adjacent(50, 1); // f1 has no reciprocal edge -> not adjacent
        let _id0 = store.add_with_indexing(f0);
        let _id1 = store.add_with_indexing(f1);
        assert!(store.find_adjacent_faces(0, 50).is_empty());
    }

    #[test]
    fn find_adjacent_faces_unknown_face_is_empty() {
        let store = FaceStore::new();
        assert!(store.find_adjacent_faces(99, 50).is_empty());
    }

    /// Regression lock for BUG 1: `len()`/`is_empty()` must agree with
    /// `iter().count()` even after removals leave tombstoned slots
    /// behind. Before the fix, `len()` read `self.faces.len()` (the raw
    /// backing Vec, tombstones included) while `iter()` filtered them
    /// out via `is_live` — the two disagreed after any `remove`.
    #[test]
    fn len_agrees_with_iter_count_after_removals() {
        let mut store = FaceStore::new();
        let ids: Vec<FaceId> = (0..5)
            .map(|_| store.add(Face::new(999, 0, 0, FaceOrientation::Forward)))
            .collect();
        assert_eq!(store.len(), 5);
        assert_eq!(store.len(), store.iter().count());

        store.remove(ids[1]);
        store.remove(ids[3]);
        assert_eq!(
            store.len(),
            store.iter().count(),
            "len() must agree with iter().count() after removals"
        );
        assert_eq!(store.len(), 3);
        assert!(!store.is_empty());

        for &id in &ids {
            store.remove(id);
        }
        assert_eq!(store.len(), 0);
        assert_eq!(store.len(), store.iter().count());
        assert!(store.is_empty());
    }
}

/// Validation result for faces
#[derive(Debug, Clone)]
pub struct FaceValidation {
    pub is_valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod uv_trim_mask_tests {
    use super::*;
    use crate::math::{Point3, Vector3};
    use crate::primitives::curve::{Circle, CurveStore, Line, ParameterRange};
    use crate::primitives::edge::{Edge, EdgeOrientation, EdgeStore};
    use crate::primitives::r#loop::{Loop, LoopStore, LoopType};
    use crate::primitives::surface::Cylinder;
    use crate::primitives::vertex::VertexStore;

    const R: f64 = 10.0;
    const H: f64 = 20.0;

    /// The stores for a cylinder wall whose outer loop is a real seamed
    /// rectangle in `(u, v)`: bottom circle, seam, top circle, seam.
    fn wall_stores() -> (VertexStore, EdgeStore, CurveStore, LoopStore, LoopId) {
        let mut vertices = VertexStore::with_capacity(4);
        let mut edges = EdgeStore::new();
        let mut curves = CurveStore::new();
        let mut loops = LoopStore::new();

        let vb = vertices.add_unchecked_with_tolerance(R, 0.0, 0.0, 1e-6);
        let vt = vertices.add_unchecked_with_tolerance(R, 0.0, H, 1e-6);
        let bottom = curves.add(Box::new(
            Circle::new(Point3::ORIGIN, Vector3::Z, R).expect("bottom circle"),
        ));
        let top = curves.add(Box::new(
            Circle::new(Point3::new(0.0, 0.0, H), Vector3::Z, R).expect("top circle"),
        ));
        let seam = curves.add(Box::new(Line::new(
            Point3::new(R, 0.0, 0.0),
            Point3::new(R, 0.0, H),
        )));

        let eb = edges.add(Edge::new(
            0,
            vb,
            vb,
            bottom,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        let et = edges.add(Edge::new(
            0,
            vt,
            vt,
            top,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));
        let es = edges.add(Edge::new(
            0,
            vb,
            vt,
            seam,
            EdgeOrientation::Forward,
            ParameterRange::new(0.0, 1.0),
        ));

        let mut outer = Loop::new(0, LoopType::Outer);
        outer.add_edge(eb, true);
        outer.add_edge(es, true);
        outer.add_edge(et, false);
        outer.add_edge(es, false);
        let outer_id = loops.add(outer);
        (vertices, edges, curves, loops, outer_id)
    }

    /// A hole the mask cannot project is a REFUSAL, not a silent drop.
    ///
    /// Same class as the branch defect, and it reaches the same field: if an
    /// inner loop yields fewer than three `(u, v)` samples there is no boundary
    /// to subtract, and dropping it makes the face integrate as though the hole
    /// were never declared — an over-report with nothing said.
    ///
    /// Note the asymmetry with the OUTER loop, which is deliberate and
    /// documented in `UvTrimMask::build`: fewer than three samples there is a
    /// meaningful state (a seam-degenerate boundary, i.e. the face covers the
    /// whole surface) and is answered. On an inner loop it has no reading at
    /// all — a hole that bounds nothing is either degenerate or a projection
    /// that failed, and neither says how much area to remove.
    ///
    /// Tested against `UvTrimMask::build` directly, NOT through `query_face`.
    /// The first attempt attached an empty inner loop to a boolean-produced
    /// wall and asserted the area refused — it did, but for an unrelated
    /// reason: `Face::compute_stats` computes a perimeter over `all_loops()`
    /// first and fails on the empty loop before the mask is ever built. That
    /// test passed under a mutation that restored the silent drop, i.e. it
    /// proved nothing. This one isolates the unit that changed.
    #[test]
    fn an_unprojectable_hole_refuses_the_mask() {
        let (_v, edges, curves, mut loops, outer_id) = wall_stores();
        let surface = Cylinder::new_finite(Point3::ORIGIN, Vector3::Z, R, H).expect("cylinder");

        // Control: the same wall with NO holes builds a mask.
        let plain = Face::new(0, 0, outer_id, FaceOrientation::Forward);
        assert!(
            UvTrimMask::build(&plain, &loops, &edges, &curves, &surface).is_some(),
            "the wall alone must build a mask — otherwise the refusal below \
             says nothing about the hole"
        );

        // An inner loop with no edges projects to nothing.
        let empty_hole = loops.add(Loop::new(0, LoopType::Inner));
        let mut holed = Face::new(0, 0, outer_id, FaceOrientation::Forward);
        holed.add_inner_loop(empty_hole);

        assert!(
            UvTrimMask::build(&holed, &loops, &edges, &curves, &surface).is_none(),
            "a hole that does not project to a (u, v) boundary must refuse the \
             mask, not be dropped from it"
        );
    }
}
