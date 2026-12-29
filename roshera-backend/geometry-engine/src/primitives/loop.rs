//! Loop representation for B-Rep topology.
//!
//! Features:
//! - Winding-number computation for robust point-in-loop tests
//! - Loop simplification and cleanup
//! - Self-intersection detection
//! - Convexity analysis
//! - Loop offsetting for tool paths
//! - Hierarchical loop trees for complex faces
//!
//! Indexed access into edge-list and vertex-sample arrays is the canonical
//! idiom for loop traversal and winding-number computation — all `arr[i]`
//! sites use indices bounded by loop edge count or sample density. Matches
//! the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::{consts, MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::CurveStore,
    edge::{EdgeId, EdgeIntersectionType, EdgeStore},
    vertex::{VertexId, VertexStore},
};
use std::collections::HashMap;

/// Loop ID type
pub type LoopId = u32;

/// Invalid loop ID constant
pub const INVALID_LOOP_ID: LoopId = u32::MAX;

/// Loop type classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoopType {
    /// Outer boundary of a face
    Outer,
    /// Inner boundary (hole) in a face
    Inner,
    /// Unknown/unclassified
    Unknown,
}

/// Loop convexity classification
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Convexity {
    /// All interior angles < 180°
    Convex,
    /// At least one interior angle > 180°
    Concave,
    /// Contains both convex and concave regions
    Mixed,
    /// Degenerate or undefined
    Unknown,
}

/// Loop statistics for analysis
#[derive(Debug, Clone)]
pub struct LoopStats {
    /// Total length of loop
    pub perimeter: f64,
    /// Area enclosed by loop
    pub area: f64,
    /// Centroid of loop
    pub centroid: Point3,
    /// Bounding box min
    pub bbox_min: Point3,
    /// Bounding box max
    pub bbox_max: Point3,
    /// Convexity classification
    pub convexity: Convexity,
    /// Number of self-intersections
    pub self_intersections: usize,
    /// Maximum curvature
    pub max_curvature: f64,
}

/// Loop representation
#[derive(Debug, Clone)]
pub struct Loop {
    /// Unique identifier
    pub id: LoopId,
    /// Ordered list of edge IDs
    pub edges: Vec<EdgeId>,
    /// Edge orientations (true = forward, false = backward)
    pub orientations: Vec<bool>,
    /// Loop type
    pub loop_type: LoopType,
    /// Parent loop ID (for hierarchical faces)
    pub parent_loop: Option<LoopId>,
    /// Child loops (holes within this loop)
    pub child_loops: Vec<LoopId>,
    /// Cached statistics
    cached_stats: Option<LoopStats>,
}

impl Loop {
    /// Create new loop
    pub fn new(id: LoopId, loop_type: LoopType) -> Self {
        Self {
            id,
            edges: Vec::new(),
            orientations: Vec::new(),
            loop_type,
            parent_loop: None,
            child_loops: Vec::new(),
            cached_stats: None,
        }
    }

    /// Create loop with capacity
    pub fn with_capacity(id: LoopId, loop_type: LoopType, capacity: usize) -> Self {
        Self {
            id,
            edges: Vec::with_capacity(capacity),
            orientations: Vec::with_capacity(capacity),
            loop_type,
            parent_loop: None,
            child_loops: Vec::new(),
            cached_stats: None,
        }
    }

    /// Add edge to loop
    #[inline]
    pub fn add_edge(&mut self, edge_id: EdgeId, forward: bool) {
        self.edges.push(edge_id);
        self.orientations.push(forward);
        self.invalidate_cache();
    }

    /// Insert edge at index
    pub fn insert_edge(&mut self, index: usize, edge_id: EdgeId, forward: bool) {
        self.edges.insert(index, edge_id);
        self.orientations.insert(index, forward);
        self.invalidate_cache();
    }

    /// Remove edge at index
    pub fn remove_edge(&mut self, index: usize) -> Option<(EdgeId, bool)> {
        if index < self.edges.len() {
            let edge = self.edges.remove(index);
            let orient = self.orientations.remove(index);
            self.invalidate_cache();
            Some((edge, orient))
        } else {
            None
        }
    }

    /// Invalidate cached statistics
    #[inline]
    pub(crate) fn invalidate_cache(&mut self) {
        self.cached_stats = None;
    }

    /// Get vertices in order with efficient caching
    pub fn vertices_cached(&self, edge_store: &EdgeStore) -> MathResult<Vec<VertexId>> {
        if self.is_empty() {
            return Ok(Vec::new());
        }

        let mut vertices = Vec::with_capacity(self.edges.len());

        for i in 0..self.edges.len() {
            let edge = edge_store
                .get(self.edges[i])
                .ok_or(MathError::InvalidParameter(format!(
                    "Edge {} not found",
                    self.edges[i]
                )))?;

            let vertex = if self.orientations[i] {
                edge.start_vertex
            } else {
                edge.end_vertex
            };

            vertices.push(vertex);
        }

        Ok(vertices)
    }

    /// Compute loop statistics (cached)
    #[allow(clippy::expect_used)] // cached_stats populated immediately above when None
    pub fn compute_stats(
        &mut self,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        normal: &Vector3,
    ) -> MathResult<&LoopStats> {
        if self.cached_stats.is_none() {
            let vertices = self.vertices_cached(edge_store)?;

            // Calculate perimeter
            let mut perimeter = 0.0;
            for i in 0..self.edges.len() {
                let edge = edge_store
                    .get(self.edges[i])
                    .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;

                // Compute accurate arc length (non-caching since we have immutable reference)
                perimeter += edge.compute_arc_length(curve_store, Tolerance::default())?;
            }

            // Area and centroid of the region the loop's CURVES bound.
            let (area, centroid) =
                self.compute_area_and_centroid(edge_store, curve_store, normal)?;

            // Calculate bounding box
            let (bbox_min, bbox_max) = self.compute_bbox(&vertices, vertex_store)?;

            // Analyze convexity
            let convexity = self.analyze_convexity(&vertices, vertex_store, normal)?;

            // Count self-intersections
            let self_intersections = self.count_self_intersections(edge_store, curve_store)?;

            // Find maximum curvature
            let max_curvature = self.find_max_curvature(edge_store, curve_store)?;

            self.cached_stats = Some(LoopStats {
                perimeter,
                area,
                centroid,
                bbox_min,
                bbox_max,
                convexity,
                self_intersections,
                max_curvature,
            });
        }

        Ok(self
            .cached_stats
            .as_ref()
            .expect("cached_stats populated above when None"))
    }

    /// Area and centroid of the planar region the loop bounds, integrated
    /// along its edges' CURVES (Green's theorem), not the polygon of its
    /// vertices: a hole made of three arcs has three vertices, and their
    /// triangle (11.69 for a Ø6 hole) is not the hole (28.27); a hole made
    /// of one closed circle has one vertex and no polygon at all.
    ///
    /// Each curved edge is split into sub-intervals; on each, the boundary is
    /// replaced by the quadratic through its ends and midpoint, whose
    /// `½∮(u dv − v du)` is exact (`A×B + A×C + B×C/3` for `A + Bs + Cs²`),
    /// so the area converges as h⁴. Straight edges are one exact interval.
    /// The loop is projected onto the coordinate plane closest to `normal`
    /// ("drop the dominant component"), which preserves an axis-aligned
    /// face's area exactly.
    fn compute_area_and_centroid(
        &self,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        normal: &Vector3,
    ) -> MathResult<(f64, Point3)> {
        const CURVED_INTERVALS: usize = 32;
        let abs_normal = normal.abs();
        let (u_idx, v_idx, dropped_idx) =
            if abs_normal.x >= abs_normal.y && abs_normal.x >= abs_normal.z {
                (1, 2, 0) // YZ plane (drop X)
            } else if abs_normal.y >= abs_normal.z {
                (0, 2, 1) // XZ plane (drop Y)
            } else {
                (0, 1, 2) // XY plane (drop Z)
            };
        let coords = |p: Point3| [p.x, p.y, p.z];
        let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];

        let mut area = 0.0;
        // The polyline through every sample, in loop order, for the centroid.
        let mut ring: Vec<[f64; 3]> = Vec::new();
        for (i, &edge_id) in self.edges.iter().enumerate() {
            let edge = edge_store
                .get(edge_id)
                .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;
            let curve = curve_store
                .get(edge.curve_id)
                .ok_or(MathError::InvalidParameter("Invalid curve ID".to_string()))?;
            let forward = self.orientations.get(i).copied().unwrap_or(true);
            let intervals = if curve.is_linear(Tolerance::default()) {
                1
            } else {
                CURVED_INTERVALS
            };
            let at = |s: f64| -> MathResult<[f64; 3]> {
                let t = if forward { s } else { 1.0 - s };
                edge.evaluate(t, curve_store).map(coords)
            };
            for k in 0..intervals {
                let s0 = k as f64 / intervals as f64;
                let s1 = (k + 1) as f64 / intervals as f64;
                let p0 = at(s0)?;
                let pm = at(0.5 * (s0 + s1))?;
                let p1 = at(s1)?;
                let flat = |p: [f64; 3]| [p[u_idx], p[v_idx]];
                let (q0, qm, q1) = (flat(p0), flat(pm), flat(p1));
                // P(s) = A + B s + C s², through q0, qm, q1 at s = 0, ½, 1.
                let a = q0;
                let b = [
                    -3.0 * q0[0] + 4.0 * qm[0] - q1[0],
                    -3.0 * q0[1] + 4.0 * qm[1] - q1[1],
                ];
                let c = [
                    2.0 * q0[0] - 4.0 * qm[0] + 2.0 * q1[0],
                    2.0 * q0[1] - 4.0 * qm[1] + 2.0 * q1[1],
                ];
                area += 0.5 * (cross(a, b) + cross(a, c) + cross(b, c) / 3.0);
                ring.push(p0);
                if intervals > 1 {
                    ring.push(pm);
                }
            }
        }
        let n = ring.len();
        if n == 0 {
            return Err(MathError::InvalidParameter("Loop has no edges".to_string()));
        }
        let dropped_avg = ring.iter().map(|p| p[dropped_idx]).sum::<f64>() / n as f64;

        // Centroid of the sample polygon (its area converges as h², ample
        // for a centroid; the reported AREA is the quadratic integral above).
        let (mut poly_area, mut cx, mut cy) = (0.0, 0.0, 0.0);
        for i in 0..n {
            let (p1, p2) = (ring[i], ring[(i + 1) % n]);
            let (u1, v1, u2, v2) = (p1[u_idx], p1[v_idx], p2[u_idx], p2[v_idx]);
            let a = u1 * v2 - u2 * v1;
            poly_area += a;
            cx += (u1 + u2) * a;
            cy += (v1 + v2) * a;
        }
        poly_area *= 0.5;
        let area_abs = area.abs();
        if area_abs < consts::EPSILON || poly_area.abs() < consts::EPSILON {
            // Degenerate loop: the average of its samples.
            let mut sum = [0.0; 3];
            for p in &ring {
                for k in 0..3 {
                    sum[k] += p[k];
                }
            }
            let centroid = Point3::new(sum[0] / n as f64, sum[1] / n as f64, sum[2] / n as f64);
            return Ok((0.0, centroid));
        }
        cx /= 6.0 * poly_area;
        cy /= 6.0 * poly_area;
        let mut c = [0.0; 3];
        c[u_idx] = cx;
        c[v_idx] = cy;
        c[dropped_idx] = dropped_avg;
        Ok((area_abs, Point3::new(c[0], c[1], c[2])))
    }

    /// Compute bounding box
    fn compute_bbox(
        &self,
        vertices: &[VertexId],
        vertex_store: &VertexStore,
    ) -> MathResult<(Point3, Point3)> {
        let mut min = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);

        for &vid in vertices {
            let v = vertex_store
                .get(vid)
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;

            min.x = min.x.min(v.position[0]);
            min.y = min.y.min(v.position[1]);
            min.z = min.z.min(v.position[2]);

            max.x = max.x.max(v.position[0]);
            max.y = max.y.max(v.position[1]);
            max.z = max.z.max(v.position[2]);
        }

        Ok((min, max))
    }

    /// Analyze loop convexity
    fn analyze_convexity(
        &self,
        vertices: &[VertexId],
        vertex_store: &VertexStore,
        normal: &Vector3,
    ) -> MathResult<Convexity> {
        if vertices.len() < 3 {
            return Ok(Convexity::Unknown);
        }

        let mut has_convex = false;
        let mut has_concave = false;

        for i in 0..vertices.len() {
            let prev = vertex_store
                .get(vertices[if i == 0 { vertices.len() - 1 } else { i - 1 }])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let curr = vertex_store
                .get(vertices[i])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let next = vertex_store
                .get(vertices[(i + 1) % vertices.len()])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;

            let v1 = Vector3::new(
                curr.position[0] - prev.position[0],
                curr.position[1] - prev.position[1],
                curr.position[2] - prev.position[2],
            );
            let v2 = Vector3::new(
                next.position[0] - curr.position[0],
                next.position[1] - curr.position[1],
                next.position[2] - curr.position[2],
            );

            let cross = v1.cross(&v2);
            let dot = cross.dot(normal);

            if dot > consts::EPSILON {
                has_convex = true;
            } else if dot < -consts::EPSILON {
                has_concave = true;
            }

            if has_convex && has_concave {
                return Ok(Convexity::Mixed);
            }
        }

        if has_concave {
            Ok(Convexity::Concave)
        } else if has_convex {
            Ok(Convexity::Convex)
        } else {
            Ok(Convexity::Unknown)
        }
    }

    /// Count self-intersections
    fn count_self_intersections(
        &self,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
    ) -> MathResult<usize> {
        let mut count = 0;

        // Check each edge pair
        for i in 0..self.edges.len() {
            for j in i + 2..self.edges.len() {
                // Skip adjacent edges
                if j == i + 1 || (i == 0 && j == self.edges.len() - 1) {
                    continue;
                }

                let edge1 = edge_store
                    .get(self.edges[i])
                    .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;
                let edge2 = edge_store
                    .get(self.edges[j])
                    .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;

                // A seam is walked once each way: that is one edge, or two
                // along each other, and not a loop crossing itself.
                if self.edges[i] == self.edges[j] {
                    continue;
                }
                count += edge1
                    .intersect_edge(edge2, curve_store, Tolerance::default())?
                    .iter()
                    .filter(|x| x.intersection_type == EdgeIntersectionType::Crossing)
                    .count();
            }
        }

        Ok(count)
    }

    /// Find maximum curvature
    fn find_max_curvature(
        &self,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
    ) -> MathResult<f64> {
        let mut max_curvature: f64 = 0.0;

        for &edge_id in &self.edges {
            let edge = edge_store
                .get(edge_id)
                .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;

            // Sample curvature at several points
            for i in 0..=10 {
                let t = i as f64 / 10.0;
                if let Ok(k) = edge.curvature_at(t, curve_store) {
                    max_curvature = max_curvature.max(k.abs());
                }
            }
        }

        Ok(max_curvature)
    }

    /// Robust point-in-loop test using winding number
    pub fn contains_point(
        &self,
        point: &Point3,
        normal: &Vector3,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<bool> {
        let winding = self.winding_number(point, normal, vertex_store, edge_store)?;
        Ok(winding.abs() > 0.5)
    }

    /// Calculate winding number (more robust than ray casting)
    pub fn winding_number(
        &self,
        point: &Point3,
        normal: &Vector3,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<f64> {
        let vertices = self.vertices_cached(edge_store)?;
        if vertices.len() < 3 {
            return Ok(0.0);
        }

        // Project to best plane
        let abs_normal = normal.abs();
        let (u_idx, v_idx) = if abs_normal.x > abs_normal.y && abs_normal.x > abs_normal.z {
            (1, 2)
        } else if abs_normal.y > abs_normal.z {
            (0, 2)
        } else {
            (0, 1)
        };

        let test_u = [point.x, point.y, point.z][u_idx];
        let test_v = [point.x, point.y, point.z][v_idx];

        let mut winding = 0.0;

        for i in 0..vertices.len() {
            let v1 = vertex_store
                .get(vertices[i])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let v2 = vertex_store
                .get(vertices[(i + 1) % vertices.len()])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;

            let u1 = v1.position[u_idx] - test_u;
            let v1 = v1.position[v_idx] - test_v;
            let u2 = v2.position[u_idx] - test_u;
            let v2 = v2.position[v_idx] - test_v;

            // Calculate angle
            let angle = (u1 * v2 - u2 * v1).atan2(u1 * u2 + v1 * v2);
            winding += angle;
        }

        Ok(winding / (2.0 * std::f64::consts::PI))
    }

    /// Simplify loop by removing collinear vertices
    pub fn simplify(
        &mut self,
        tolerance: f64,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<usize> {
        let vertices = self.vertices_cached(edge_store)?;
        if vertices.len() < 4 {
            return Ok(0); // Can't simplify further
        }

        let mut to_remove = Vec::new();

        for i in 0..vertices.len() {
            let prev = vertex_store
                .get(vertices[if i == 0 { vertices.len() - 1 } else { i - 1 }])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let curr = vertex_store
                .get(vertices[i])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let next = vertex_store
                .get(vertices[(i + 1) % vertices.len()])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;

            // Check if curr is collinear with prev and next
            let v1 = Vector3::new(
                curr.position[0] - prev.position[0],
                curr.position[1] - prev.position[1],
                curr.position[2] - prev.position[2],
            );
            let v2 = Vector3::new(
                next.position[0] - curr.position[0],
                next.position[1] - curr.position[1],
                next.position[2] - curr.position[2],
            );

            let cross = v1.cross(&v2);
            if cross.magnitude() < tolerance {
                to_remove.push(i);
            }
        }

        // Remove edges in reverse order
        for &idx in to_remove.iter().rev() {
            self.remove_edge(idx);
        }

        Ok(to_remove.len())
    }

    /// Offset loop by distance (for tool paths)
    pub fn offset(
        &self,
        distance: f64,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
    ) -> MathResult<Vec<Point3>> {
        let vertices = self.vertices_cached(edge_store)?;
        if vertices.len() < 3 {
            return Err(MathError::InvalidParameter(
                "Loop has fewer than 3 vertices".to_string(),
            ));
        }

        let mut offset_points = Vec::with_capacity(vertices.len());

        // Calculate offset for each vertex
        for i in 0..vertices.len() {
            let prev_idx = if i == 0 { vertices.len() - 1 } else { i - 1 };
            let _next_idx = (i + 1) % vertices.len();

            // Get edges
            let edge1 = edge_store
                .get(self.edges[prev_idx])
                .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;
            let edge2 = edge_store
                .get(self.edges[i])
                .ok_or(MathError::InvalidParameter("Edge not found".to_string()))?;

            // Get tangents at vertex
            let t1 = edge1.tangent_at(1.0, curve_store)?;
            let t2 = edge2.tangent_at(0.0, curve_store)?;

            // Calculate bisector
            let bisector = (t1.normalize()? - t2.normalize()?).normalize()?;

            // Calculate offset distance along bisector
            let half_angle = t1.angle(&t2).unwrap_or(0.0) / 2.0;
            let offset_dist = distance / half_angle.sin().abs().max(0.1);

            // Get vertex position and offset
            let v = vertex_store
                .get(vertices[i])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let pos = Point3::new(v.position[0], v.position[1], v.position[2]);

            offset_points.push(pos + bisector * offset_dist);
        }

        Ok(offset_points)
    }
}

// Preserve original methods for compatibility
impl Loop {
    #[inline]
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    pub fn edge_at(&self, index: usize) -> Option<(EdgeId, bool)> {
        if index < self.edges.len() {
            Some((self.edges[index], self.orientations[index]))
        } else {
            None
        }
    }

    #[inline]
    pub fn next_index(&self, index: usize) -> usize {
        (index + 1) % self.edges.len()
    }

    #[inline]
    pub fn prev_index(&self, index: usize) -> usize {
        if index == 0 {
            self.edges.len() - 1
        } else {
            index - 1
        }
    }

    pub fn find_edge(&self, edge_id: EdgeId) -> Option<usize> {
        self.edges.iter().position(|&e| e == edge_id)
    }

    pub fn vertices(&self, edge_store: &EdgeStore) -> MathResult<Vec<VertexId>> {
        self.vertices_cached(edge_store)
    }

    pub fn area(
        &mut self,
        normal: &Vector3,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<f64> {
        let stats = self.compute_stats(vertex_store, edge_store, &CurveStore::new(), normal)?;
        Ok(stats.area)
    }

    pub fn centroid(
        &mut self,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<Point3> {
        let stats =
            self.compute_stats(vertex_store, edge_store, &CurveStore::new(), &Vector3::Z)?;
        Ok(stats.centroid)
    }

    pub fn reverse(&mut self) {
        self.edges.reverse();
        self.orientations.reverse();
        for orient in &mut self.orientations {
            *orient = !*orient;
        }
        self.invalidate_cache();
    }
}

/// Loop store with spatial indexing
#[derive(Debug)]
pub struct LoopStore {
    /// Loop data
    loops: Vec<Loop>,
    /// Edge to loops mapping
    edge_to_loops: HashMap<EdgeId, Vec<LoopId>>,
    /// Hierarchical loop tree
    root_loops: Vec<LoopId>,
    /// Next available ID
    next_id: LoopId,
    /// Statistics
    pub stats: LoopStoreStats,
}

#[derive(Debug, Default, Clone)]
pub struct LoopStoreStats {
    pub total_created: u64,
    pub total_deleted: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
}

impl LoopStore {
    /// The id the next loop added will get (document-stable ids: the
    /// store's allocation cursor).
    pub fn allocation_next_id(&self) -> LoopId {
        self.next_id
    }

    /// Raise the allocation cursor to `to`; never lowers it, so an id once
    /// handed out is never handed out again. Ids are positions in this
    /// store, so the gap is filled with dead slots -- exactly what a removal
    /// leaves -- and the next add lands at `to`.
    pub fn raise_allocation_next_id(&mut self, to: LoopId) {
        while self.loops.len() < to as usize {
            self.loops.push(Loop::new(INVALID_LOOP_ID, LoopType::Outer));
        }
        self.next_id = self.next_id.max(to);
    }

    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            loops: Vec::with_capacity(capacity),
            edge_to_loops: HashMap::new(),
            root_loops: Vec::new(),
            next_id: 0,
            stats: LoopStoreStats::default(),
        }
    }

    /// Deep copy of this store for the F2-δ ModelSnapshot primitive.
    /// All sub-stores derive `Clone`; nothing here is concurrent state.
    pub(crate) fn deep_copy(&self) -> Self {
        Self {
            loops: self.loops.clone(),
            edge_to_loops: self.edge_to_loops.clone(),
            root_loops: self.root_loops.clone(),
            next_id: self.next_id,
            stats: self.stats.clone(),
        }
    }

    /// Add loop with MAXIMUM SPEED - no DashMap operations
    #[inline(always)]
    pub fn add(&mut self, mut loop_: Loop) -> LoopId {
        loop_.id = self.next_id;

        // FAST PATH: Skip expensive DashMap indexing operations
        // The edge_to_loops DashMap operations are too expensive for primitive creation

        // Update hierarchy (non-DashMap operation)
        if loop_.parent_loop.is_none() {
            self.root_loops.push(loop_.id);
        }

        self.loops.push(loop_);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// Add loop with full indexing (use when queries are needed)
    pub fn add_with_indexing(&mut self, mut loop_: Loop) -> LoopId {
        loop_.id = self.next_id;

        // Update edge index - expensive DashMap operations
        for &edge_id in &loop_.edges {
            self.edge_to_loops
                .entry(edge_id)
                .or_default()
                .push(loop_.id);
        }

        // Update hierarchy
        if loop_.parent_loop.is_none() {
            self.root_loops.push(loop_.id);
        }

        self.loops.push(loop_);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// The single definition of "does this loop id currently exist".
    /// `get`, `get_mut` and `iter` all route through this — see the parity
    /// comment on `EdgeStore::get` (Task #89) for why a second, divergent
    /// liveness check at each accessor is the bug, not the fix.
    #[inline(always)]
    pub fn is_live(&self, id: LoopId) -> bool {
        self.loops
            .get(id as usize)
            .is_some_and(|l| l.id != INVALID_LOOP_ID)
    }

    #[inline(always)]
    pub fn get(&self, id: LoopId) -> Option<&Loop> {
        if self.is_live(id) {
            self.loops.get(id as usize)
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn get_mut(&mut self, id: LoopId) -> Option<&mut Loop> {
        if self.is_live(id) {
            self.loops.get_mut(id as usize)
        } else {
            None
        }
    }

    /// Remove a loop from the store
    pub fn remove(&mut self, id: LoopId) -> Option<Loop> {
        let idx = id as usize;
        if idx < self.loops.len() {
            let loop_ = self.loops.get(idx).cloned();

            if let Some(ref l) = loop_ {
                // Remove from edge indices
                for &edge_id in &l.edges {
                    if let Some(loops) = self.edge_to_loops.get_mut(&edge_id) {
                        loops.retain(|&lid| lid != id);
                    }
                }

                // Remove from root loops if applicable
                if l.parent_loop.is_none() {
                    self.root_loops.retain(|&lid| lid != id);
                }

                // Mark as deleted
                self.loops[idx] = Loop::new(INVALID_LOOP_ID, LoopType::Outer);
                self.stats.total_deleted += 1;
            }

            loop_
        } else {
            None
        }
    }

    /// Iterate over all loops
    pub fn iter(&self) -> impl Iterator<Item = (LoopId, &Loop)> + '_ {
        self.loops
            .iter()
            .enumerate()
            .filter(move |(idx, _)| self.is_live(*idx as LoopId))
            .map(|(idx, l)| (idx as LoopId, l))
    }

    #[inline]
    pub fn loops_with_edge(&self, edge_id: EdgeId) -> &[LoopId] {
        self.edge_to_loops
            .get(&edge_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Number of live loops — agrees with `iter().count()` by
    /// construction (same `is_live` predicate). O(slot_count); `remove`
    /// has no double-remove guard, so a cached live counter derived
    /// from `stats.total_deleted` would silently double-decrement —
    /// not used for that reason.
    #[inline]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// True if there are no live loops.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// Backing-slot extent (includes tombstoned/removed slots). Callers
    /// that want "how many live loops" must use [`LoopStore::len`], not
    /// this — it is capacity/allocation-extent, not liveness.
    #[inline(always)]
    pub fn slot_count(&self) -> usize {
        self.loops.len()
    }
}

impl Default for LoopStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod loop_store_liveness_tests {
    use super::*;

    /// Regression lock for BUG 1: `len()`/`is_empty()` must agree with
    /// `iter().count()` even after removals leave tombstoned slots
    /// behind. Before the fix, `len()` read `self.loops.len()` (the
    /// raw backing Vec, tombstones included) while `iter()` filtered
    /// them out via `is_live` — the two disagreed after any `remove`.
    #[test]
    fn len_agrees_with_iter_count_after_removals() {
        let mut store = LoopStore::new();
        let ids: Vec<LoopId> = (0..5)
            .map(|_| store.add(Loop::new(0, LoopType::Outer)))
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
