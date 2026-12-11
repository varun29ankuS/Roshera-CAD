//! Shell representation for B-Rep topology.
//!
//! Features:
//! - Manifold and non-manifold shell support
//! - Face adjacency graphs
//! - Shell sewing and healing
//! - Point-in-shell tests (winding number)
//! - Shell boolean operations
//! - Volume and mass-property calculations
//! - Shell offset generation
//! - Multi-threaded validation
//!
//! Indexed access into face/edge buffers is the canonical idiom for shell
//! traversal — all `arr[i]` sites use indices bounded by topology length.
//! Matches the numerical-kernel pattern used in nurbs.rs.
#![allow(clippy::indexing_slicing)]

use crate::math::{consts, MathError, MathResult, Point3, Tolerance, Vector3};
use crate::primitives::{
    curve::CurveStore,
    edge::{EdgeId, EdgeStore},
    face::{Face, FaceId, FaceOrientation, FaceStore},
    r#loop::LoopStore,
    surface::SurfaceStore,
    vertex::VertexStore,
};
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Shell ID type
pub type ShellId = u32;

/// Invalid shell ID constant
pub const INVALID_SHELL_ID: ShellId = u32::MAX;

/// Shell type classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellType {
    /// Closed shell (encloses volume)
    Closed,
    /// Open shell (does not enclose volume)
    Open,
    /// Non-manifold shell (complex connectivity)
    NonManifold,
}

/// Edge connectivity in shell
#[derive(Debug, Clone)]
pub struct EdgeConnectivity {
    /// Faces using this edge (with orientation)
    pub faces: Vec<(FaceId, bool)>, // (face_id, is_forward)
    /// Is edge manifold (used by exactly 2 faces)
    pub is_manifold: bool,
    /// Is edge boundary (used by exactly 1 face)
    pub is_boundary: bool,
    /// Is edge non-manifold (used by > 2 faces)
    pub is_non_manifold: bool,
}

/// Face adjacency information
#[derive(Debug, Clone)]
pub struct FaceAdjacency {
    /// Adjacent faces by edge
    pub adjacent_faces: HashMap<EdgeId, Vec<FaceId>>,
    /// Vertex-connected faces
    pub vertex_connected: HashSet<FaceId>,
}

/// Shell mass properties
#[derive(Debug, Clone)]
pub struct MassProperties {
    /// Volume (if closed shell)
    pub volume: Option<f64>,
    /// Surface area
    pub surface_area: f64,
    /// Center of mass
    pub center_of_mass: Point3,
    /// Inertia tensor
    pub inertia: [[f64; 3]; 3],
    /// Principal moments of inertia
    pub principal_moments: Vector3,
    /// Principal axes
    pub principal_axes: [Vector3; 3],
}

/// Shell statistics
#[derive(Debug, Clone)]
pub struct ShellStats {
    /// Number of faces
    pub face_count: usize,
    /// Number of edges
    pub edge_count: usize,
    /// Number of vertices
    pub vertex_count: usize,
    /// Number of boundary edges
    pub boundary_edge_count: usize,
    /// Number of non-manifold edges
    pub non_manifold_edge_count: usize,
    /// Euler characteristic (V - E + F)
    pub euler_characteristic: i32,
    /// Genus (for closed shells)
    pub genus: Option<i32>,
    /// Bounding box
    pub bbox_min: Point3,
    pub bbox_max: Point3,
}

/// Shell healing options
#[derive(Debug, Clone)]
pub struct HealingOptions {
    /// Maximum gap to heal
    pub max_gap: f64,
    /// Maximum angle difference for matching
    pub max_angle: f64,
    /// Allow non-manifold results
    pub allow_non_manifold: bool,
    /// Simplify small faces
    pub simplify_small_faces: bool,
    /// Minimum face area
    pub min_face_area: f64,
}

impl Default for HealingOptions {
    fn default() -> Self {
        Self {
            max_gap: 0.001,
            max_angle: 0.1,
            allow_non_manifold: false,
            simplify_small_faces: true,
            min_face_area: 1e-6,
        }
    }
}

/// Shell representation
#[derive(Debug, Clone)]
pub struct Shell {
    /// Unique identifier
    pub id: ShellId,
    /// Face IDs in this shell
    pub faces: Vec<FaceId>,
    /// Shell type
    pub shell_type: ShellType,
    /// Edge connectivity map
    edge_connectivity: Arc<RwLock<HashMap<EdgeId, EdgeConnectivity>>>,
    /// Face adjacency graph
    face_adjacency: Arc<RwLock<HashMap<FaceId, FaceAdjacency>>>,
    /// Cached statistics
    cached_stats: Option<ShellStats>,
    /// Cached mass properties
    cached_mass_props: Option<MassProperties>,
    /// Distance tolerance under which the cached mass properties were
    /// computed. Used to invalidate the cache when a caller requests
    /// volume/surface_area at a tighter precision than what's stored.
    cached_mass_props_tolerance: Option<f64>,
    /// Parent solid (if part of a solid)
    pub parent_solid: Option<u32>,
}

impl Shell {
    /// Create new shell
    pub fn new(id: ShellId, shell_type: ShellType) -> Self {
        Self {
            id,
            faces: Vec::new(),
            shell_type,
            edge_connectivity: Arc::new(RwLock::new(HashMap::new())),
            face_adjacency: Arc::new(RwLock::new(HashMap::new())),
            cached_stats: None,
            cached_mass_props: None,
            cached_mass_props_tolerance: None,
            parent_solid: None,
        }
    }

    /// Create shell with capacity
    pub fn with_capacity(id: ShellId, shell_type: ShellType, capacity: usize) -> Self {
        let mut shell = Self::new(id, shell_type);
        shell.faces.reserve(capacity);
        shell
    }

    /// Add face to shell
    pub fn add_face(&mut self, face_id: FaceId) {
        self.faces.push(face_id);
        self.invalidate_cache();
    }

    /// Add multiple faces
    pub fn add_faces(&mut self, face_ids: &[FaceId]) {
        self.faces.extend_from_slice(face_ids);
        self.invalidate_cache();
    }

    /// Remove face from shell
    pub fn remove_face(&mut self, face_id: FaceId) -> bool {
        if let Some(pos) = self.faces.iter().position(|&id| id == face_id) {
            self.faces.remove(pos);
            self.invalidate_cache();
            true
        } else {
            false
        }
    }

    /// Swap `original` for every face in `sub_faces` in a single pass.
    ///
    /// Used by [`crate::operations::imprint::imprint_curves_on_face`]
    /// when it replaces an imprinted face with its DCEL-extracted
    /// sub-faces. Cheaper than `remove_face` + N × `add_face` because
    /// the cached stats and edge-connectivity caches are invalidated
    /// exactly once instead of `N + 1` times.
    ///
    /// Returns `true` if `original` was present and was replaced;
    /// `false` if it was not in the shell (in which case the shell is
    /// left untouched and `sub_faces` are NOT appended — the caller's
    /// invariant "I'm replacing a known face" was violated and we
    /// surface that as a no-op rather than silently growing the shell).
    pub fn replace_face_with_partition(&mut self, original: FaceId, sub_faces: &[FaceId]) -> bool {
        let Some(pos) = self.faces.iter().position(|&id| id == original) else {
            return false;
        };
        self.faces.remove(pos);
        self.faces.extend_from_slice(sub_faces);
        self.invalidate_cache();
        true
    }

    /// Invalidate cached data
    fn invalidate_cache(&mut self) {
        self.cached_stats = None;
        self.cached_mass_props = None;
        self.cached_mass_props_tolerance = None;
    }

    /// Build connectivity information
    #[allow(clippy::expect_used)] // adjacent_faces[edge_id] inserted in same loop iteration above
    pub fn build_connectivity(
        &mut self,
        face_store: &FaceStore,
        loop_store: &LoopStore,
    ) -> MathResult<()> {
        let mut edge_conn = self.edge_connectivity.write();
        let mut face_adj = self.face_adjacency.write();

        edge_conn.clear();
        face_adj.clear();

        // Build edge connectivity
        for &face_id in &self.faces {
            let face = face_store
                .get(face_id)
                .ok_or(MathError::InvalidParameter(format!(
                    "Face {} not found",
                    face_id
                )))?;

            let mut adj = FaceAdjacency {
                adjacent_faces: HashMap::new(),
                vertex_connected: HashSet::new(),
            };

            for &loop_id in &face.all_loops() {
                let loop_ = loop_store
                    .get(loop_id)
                    .ok_or(MathError::InvalidParameter(format!(
                        "Loop {} not found",
                        loop_id
                    )))?;

                for i in 0..loop_.edges.len() {
                    let edge_id = loop_.edges[i];
                    let is_forward = loop_.orientations[i];

                    // Update edge connectivity
                    let conn = edge_conn.entry(edge_id).or_insert(EdgeConnectivity {
                        faces: Vec::new(),
                        is_manifold: false,
                        is_boundary: false,
                        is_non_manifold: false,
                    });

                    conn.faces.push((face_id, is_forward));

                    // Update face adjacency
                    adj.adjacent_faces.entry(edge_id).or_default();
                }
            }

            face_adj.insert(face_id, adj);
        }

        // Classify edges
        for conn in edge_conn.values_mut() {
            match conn.faces.len() {
                1 => {
                    conn.is_boundary = true;
                    conn.is_manifold = false;
                    conn.is_non_manifold = false;
                }
                2 => {
                    conn.is_manifold = true;
                    conn.is_boundary = false;
                    conn.is_non_manifold = false;
                }
                n if n > 2 => {
                    conn.is_manifold = false;
                    conn.is_boundary = false;
                    conn.is_non_manifold = true;
                }
                _ => {}
            }
        }

        // Update face adjacencies
        for (&edge_id, conn) in edge_conn.iter() {
            for &(face_id, _) in &conn.faces {
                if let Some(adj) = face_adj.get_mut(&face_id) {
                    for &(other_face_id, _) in &conn.faces {
                        if other_face_id != face_id {
                            adj.adjacent_faces
                                .get_mut(&edge_id)
                                .expect("adjacent_faces entry for edge_id inserted in loop above")
                                .push(other_face_id);
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Get face adjacency information
    pub fn get_adjacent_faces(&self, face_id: FaceId) -> Vec<FaceId> {
        let face_adj = self.face_adjacency.read();
        if let Some(adj) = face_adj.get(&face_id) {
            let mut adjacent = HashSet::new();
            for faces in adj.adjacent_faces.values() {
                adjacent.extend(faces);
            }
            adjacent.into_iter().collect()
        } else {
            Vec::new()
        }
    }

    /// Get boundary edges
    pub fn get_boundary_edges(&self) -> Vec<EdgeId> {
        let edge_conn = self.edge_connectivity.read();
        edge_conn
            .iter()
            .filter(|(_, conn)| conn.is_boundary)
            .map(|(&edge_id, _)| edge_id)
            .collect()
    }

    /// Get non-manifold edges
    pub fn get_non_manifold_edges(&self) -> Vec<EdgeId> {
        let edge_conn = self.edge_connectivity.read();
        edge_conn
            .iter()
            .filter(|(_, conn)| conn.is_non_manifold)
            .map(|(&edge_id, _)| edge_id)
            .collect()
    }

    /// Compute shell statistics (cached)
    #[allow(clippy::expect_used)] // cached_stats populated immediately above when None
    pub fn compute_stats(
        &mut self,
        face_store: &FaceStore,
        loop_store: &LoopStore,
        edge_store: &EdgeStore,
        vertex_store: &VertexStore,
    ) -> MathResult<&ShellStats> {
        if self.cached_stats.is_none() {
            let mut vertices = HashSet::new();
            let mut edges = HashSet::new();
            let mut boundary_edges = 0;
            let mut non_manifold_edges = 0;

            let mut min_pt = Point3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
            let mut max_pt = Point3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);

            // Count unique vertices and edges
            for &face_id in &self.faces {
                let face = face_store
                    .get(face_id)
                    .ok_or(MathError::InvalidParameter("Face not found".to_string()))?;

                for &loop_id in &face.all_loops() {
                    let loop_ = loop_store
                        .get(loop_id)
                        .ok_or(MathError::InvalidParameter("Loop not found".to_string()))?;

                    for &edge_id in &loop_.edges {
                        edges.insert(edge_id);

                        if let Some(edge) = edge_store.get(edge_id) {
                            vertices.insert(edge.start_vertex);
                            vertices.insert(edge.end_vertex);

                            // Update bounding box
                            if let Some(v) = vertex_store.get(edge.start_vertex) {
                                let p = Point3::from_array(v.position);
                                min_pt = min_pt.min(&p);
                                max_pt = max_pt.max(&p);
                            }
                            if let Some(v) = vertex_store.get(edge.end_vertex) {
                                let p = Point3::from_array(v.position);
                                min_pt = min_pt.min(&p);
                                max_pt = max_pt.max(&p);
                            }
                        }
                    }
                }
            }

            // Count boundary and non-manifold edges
            let edge_conn = self.edge_connectivity.read();
            for conn in edge_conn.values() {
                if conn.is_boundary {
                    boundary_edges += 1;
                }
                if conn.is_non_manifold {
                    non_manifold_edges += 1;
                }
            }

            let v = vertices.len() as i32;
            let e = edges.len() as i32;
            let f = self.faces.len() as i32;
            let euler = v - e + f;

            // Calculate genus for closed shells: 2 - χ = 2g
            let genus = if self.shell_type == ShellType::Closed && boundary_edges == 0 {
                Some((2 - euler) / 2)
            } else {
                None
            };

            self.cached_stats = Some(ShellStats {
                face_count: self.faces.len(),
                edge_count: edges.len(),
                vertex_count: vertices.len(),
                boundary_edge_count: boundary_edges,
                non_manifold_edge_count: non_manifold_edges,
                euler_characteristic: euler,
                genus,
                bbox_min: min_pt,
                bbox_max: max_pt,
            });
        }

        Ok(self
            .cached_stats
            .as_ref()
            .expect("cached_stats populated above when None"))
    }

    /// Calculate mass properties (cached)
    #[allow(clippy::expect_used)] // cached_mass_props populated immediately above when None
    pub fn compute_mass_properties(
        &mut self,
        face_store: &mut FaceStore,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        curve_store: &CurveStore,
        surface_store: &SurfaceStore,
        density: f64,
    ) -> MathResult<&MassProperties> {
        if self.cached_mass_props.is_none() {
            let mut total_area = 0.0;
            let mut volume = 0.0;
            let mut center = Vector3::ZERO;
            let mut inertia = [[0.0; 3]; 3];

            // Calculate surface area and volume (if closed)
            for &face_id in &self.faces {
                if let Some(face) = face_store.get_mut(face_id) {
                    // `compute_stats` borrows the face mutably to populate
                    // its cache; clone the stats out so we can re-borrow
                    // the face immutably below for the outward normal.
                    let stats = face
                        .compute_stats(
                            loop_store,
                            vertex_store,
                            edge_store,
                            curve_store,
                            surface_store,
                        )?
                        .clone();

                    total_area += stats.area;

                    // Volume by Gauss / divergence theorem:
                    //   V = (1/3) ∮ x⃗ · n̂ dA
                    //     ≈ (1/3) Σ_faces (centroid · outward_normal) * area
                    // (exact for planar faces, an O(curvature) approximation
                    // for curved faces). Using `c · c` here was the source of
                    // the regression — it accidentally gave the right answer
                    // only when every face's outward normal happened to be
                    // parallel to its centroid vector, which is never true
                    // for a centred-at-origin axis-aligned box.
                    if self.shell_type == ShellType::Closed {
                        let u_mid = (face.uv_bounds[0] + face.uv_bounds[1]) * 0.5;
                        let v_mid = (face.uv_bounds[2] + face.uv_bounds[3]) * 0.5;
                        let outward_normal = face.normal_at(u_mid, v_mid, surface_store)?;
                        let contribution =
                            stats.centroid.to_vec().dot(&outward_normal) * stats.area / 3.0;
                        volume += contribution;
                        center += stats.centroid.to_vec() * stats.area;
                    }
                }
            }

            // Center of mass
            if total_area > consts::EPSILON {
                center /= total_area;
            }
            let center_of_mass = Point3::from(center);

            // Inertia tensor calculation (simplified)
            // Real implementation would integrate over volume
            if volume.abs() > consts::EPSILON {
                let mass = volume * density;

                // Approximate as uniform density
                let size = self
                    .cached_stats
                    .as_ref()
                    .map(|s| s.bbox_max - s.bbox_min)
                    .unwrap_or(Vector3::ONE);

                // Box approximation for inertia
                inertia[0][0] = mass * (size.y * size.y + size.z * size.z) / 12.0;
                inertia[1][1] = mass * (size.x * size.x + size.z * size.z) / 12.0;
                inertia[2][2] = mass * (size.x * size.x + size.y * size.y) / 12.0;
            }

            // Principal moments and axes (eigenvalues/eigenvectors of inertia)
            let principal_moments = Vector3::new(inertia[0][0], inertia[1][1], inertia[2][2]);
            let principal_axes = [Vector3::X, Vector3::Y, Vector3::Z];

            self.cached_mass_props = Some(MassProperties {
                volume: if self.shell_type == ShellType::Closed {
                    Some(volume.abs())
                } else {
                    None
                },
                surface_area: total_area,
                center_of_mass,
                inertia,
                principal_moments,
                principal_axes,
            });
        }

        Ok(self
            .cached_mass_props
            .as_ref()
            .expect("cached_mass_props populated above when None"))
    }

    /// Advanced point-in-shell test using winding number
    pub fn contains_point(
        &self,
        point: &Point3,
        face_store: &FaceStore,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        surface_store: &SurfaceStore,
        tolerance: Tolerance,
    ) -> MathResult<bool> {
        if self.shell_type != ShellType::Closed {
            return Err(MathError::InvalidParameter(
                "Shell is not closed".to_string(),
            ));
        }

        // Use winding number algorithm
        let mut winding_number = 0.0;

        for &face_id in &self.faces {
            let face = face_store
                .get(face_id)
                .ok_or(MathError::InvalidParameter("Face not found".to_string()))?;

            // Verify the face's underlying surface is still reachable in the
            // surface store. A dangling surface_id would produce silently
            // wrong winding contributions because the solid angle ignores
            // which surface the face lives on; this guard fails loudly.
            if surface_store.get(face.surface_id).is_none() {
                return Err(MathError::InvalidParameter(format!(
                    "Shell::contains_point: face {} references missing surface {}",
                    face_id, face.surface_id
                )));
            }

            // Calculate solid angle subtended by face at point
            let solid_angle =
                self.calculate_solid_angle(point, face, loop_store, vertex_store, edge_store)?;

            winding_number += solid_angle;
        }

        // Normalize to [-1, 1]
        winding_number /= 4.0 * consts::PI;

        // For a closed manifold shell, the analytic winding number is
        // exactly ±1 inside and 0 outside; numerical solid-angle
        // integration broadens this to a band whose half-width scales
        // with tolerance.distance(). We accept any |w| > (0.5 - tol)
        // as inside so that points genuinely interior to the shell —
        // but slightly perturbed by floating-point error in solid-
        // angle accumulation — still classify correctly. With the
        // default tolerance (~1e-10) this is functionally identical
        // to the previous |w| > 0.5 threshold; with looser tolerances
        // it widens the inside-band conservatively.
        let band = (tolerance.distance().clamp(0.0, 0.5)).min(0.49);
        Ok(winding_number.abs() > 0.5 - band)
    }

    /// Calculate solid angle subtended by face at point.
    ///
    /// Uses a triangle fan from `vertices[0]` over the outer loop's
    /// vertices, summing per-triangle solid angles via the
    /// Van-Oosterom & Strackee (1983) formula
    /// `Ω = 2·atan2(det, 1 + a·b + b·c + c·a)` where `a, b, c` are the
    /// unit vectors from the query point to the triangle corners.
    ///
    /// Correct for planar faces. For curved faces the fan is an
    /// approximation: a flat triangle subtends a different solid angle
    /// than the curved patch it covers. The error is bounded by the
    /// face's deviation from planarity and is acceptable for the
    /// winding-number-based point-in-shell test that consumes this
    /// value (which only needs the integer winding count, not exact Ω).
    fn calculate_solid_angle(
        &self,
        point: &Point3,
        face: &Face,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<f64> {
        let outer_loop = loop_store
            .get(face.outer_loop)
            .ok_or(MathError::InvalidParameter("Loop not found".to_string()))?;

        let vertices = outer_loop.vertices_cached(edge_store)?;
        if vertices.len() < 3 {
            return Ok(0.0);
        }

        let mut solid_angle = 0.0;

        // Triangle fan from first vertex
        let v0 = vertex_store
            .get(vertices[0])
            .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
        let p0 = Point3::from_array(v0.position) - *point;

        for i in 1..vertices.len() - 1 {
            let v1 = vertex_store
                .get(vertices[i])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;
            let v2 = vertex_store
                .get(vertices[i + 1])
                .ok_or(MathError::InvalidParameter("Vertex not found".to_string()))?;

            let p1 = Point3::from_array(v1.position) - *point;
            let p2 = Point3::from_array(v2.position) - *point;

            // Solid angle of triangle
            let angle = self.triangle_solid_angle(&p0, &p1, &p2);
            solid_angle += angle;
        }

        // Account for face orientation
        if face.orientation == FaceOrientation::Backward {
            solid_angle = -solid_angle;
        }

        Ok(solid_angle)
    }

    /// Calculate solid angle of triangle from origin
    fn triangle_solid_angle(&self, p0: &Point3, p1: &Point3, p2: &Point3) -> f64 {
        let a = p0.to_vec().normalize().unwrap_or(Vector3::X);
        let b = p1.to_vec().normalize().unwrap_or(Vector3::Y);
        let c = p2.to_vec().normalize().unwrap_or(Vector3::Z);

        let det = a.dot(&b.cross(&c));
        let ab = a.dot(&b);
        let bc = b.dot(&c);
        let ca = c.dot(&a);

        let arg = det / (1.0 + ab + bc + ca);
        2.0 * arg.atan()
    }

    /// Heal shell gaps and inconsistencies
    pub fn heal(
        &mut self,
        options: &HealingOptions,
        face_store: &mut FaceStore,
        loop_store: &mut LoopStore,
        edge_store: &mut EdgeStore,
        vertex_store: &mut VertexStore,
    ) -> MathResult<usize> {
        let mut modifications = 0;

        // Find boundary edge pairs that can be merged
        let boundary_edges = self.get_boundary_edges();
        let mut merge_pairs = Vec::new();

        for i in 0..boundary_edges.len() {
            for j in i + 1..boundary_edges.len() {
                let edge1 = edge_store.get(boundary_edges[i]);
                let edge2 = edge_store.get(boundary_edges[j]);

                if let (Some(e1), Some(e2)) = (edge1, edge2) {
                    // Check if edges can be merged
                    if self.can_merge_edges(e1, e2, vertex_store, options.max_gap) {
                        merge_pairs.push((boundary_edges[i], boundary_edges[j]));
                    }
                }
            }
        }

        // Merge edge pairs
        for (edge1_id, edge2_id) in merge_pairs {
            // Merge vertices
            if let (Some(e1), Some(e2)) = (edge_store.get(edge1_id), edge_store.get(edge2_id)) {
                vertex_store.merge_vertices(e1.start_vertex, e2.end_vertex);
                vertex_store.merge_vertices(e1.end_vertex, e2.start_vertex);
                modifications += 2;
            }
        }

        // Remove small faces if requested
        if options.simplify_small_faces {
            let mut faces_to_remove = Vec::new();

            for &face_id in &self.faces {
                if let Some(face) = face_store.get_mut(face_id) {
                    if let Ok(stats) = face.compute_stats(
                        loop_store,
                        vertex_store,
                        edge_store,
                        &CurveStore::new(),
                        &SurfaceStore::new(),
                    ) {
                        if stats.area < options.min_face_area {
                            faces_to_remove.push(face_id);
                        }
                    }
                }
            }

            for face_id in faces_to_remove {
                self.remove_face(face_id);
                modifications += 1;
            }
        }

        // Rebuild connectivity
        self.build_connectivity(face_store, loop_store)?;

        Ok(modifications)
    }

    /// Check if two edges can be merged
    fn can_merge_edges(
        &self,
        edge1: &crate::primitives::edge::Edge,
        edge2: &crate::primitives::edge::Edge,
        vertex_store: &VertexStore,
        max_gap: f64,
    ) -> bool {
        // Check if endpoints are within tolerance
        let v1_start = vertex_store.get(edge1.start_vertex);
        let v1_end = vertex_store.get(edge1.end_vertex);
        let v2_start = vertex_store.get(edge2.start_vertex);
        let v2_end = vertex_store.get(edge2.end_vertex);

        if let (Some(v1s), Some(v1e), Some(v2s), Some(v2e)) = (v1_start, v1_end, v2_start, v2_end) {
            let p1s = Point3::from_array(v1s.position);
            let p1e = Point3::from_array(v1e.position);
            let p2s = Point3::from_array(v2s.position);
            let p2e = Point3::from_array(v2e.position);

            // Check both orientations
            let forward_match = p1s.distance(&p2e) < max_gap && p1e.distance(&p2s) < max_gap;
            let reverse_match = p1s.distance(&p2s) < max_gap && p1e.distance(&p2e) < max_gap;

            forward_match || reverse_match
        } else {
            false
        }
    }
}

// Preserve original methods for compatibility
impl Shell {
    #[inline]
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// Get all face IDs in this shell
    #[inline]
    pub fn face_ids(&self) -> &Vec<FaceId> {
        &self.faces
    }

    #[inline]
    pub fn is_closed(&self) -> bool {
        self.shell_type == ShellType::Closed
    }

    pub fn find_face(&self, face_id: FaceId) -> Option<usize> {
        self.faces.iter().position(|&f| f == face_id)
    }

    pub fn edges(
        &self,
        face_store: &FaceStore,
        loop_store: &LoopStore,
    ) -> MathResult<HashSet<EdgeId>> {
        let edge_conn = self.edge_connectivity.read();

        // Hot path: the cache was populated by build_edge_connectivity and
        // mirrors the union of edges across every face's loops.
        if !edge_conn.is_empty() {
            return Ok(edge_conn.keys().cloned().collect());
        }

        // Cold path: cache empty. Walk every face → outer loop → loop edges
        // and compose the set. This branch keeps the public edges() API
        // working for shells that haven't run build_edge_connectivity yet.
        let mut out: HashSet<EdgeId> = HashSet::new();
        for &face_id in &self.faces {
            let face = face_store.get(face_id).ok_or_else(|| {
                MathError::InvalidParameter(format!(
                    "Shell::edges: face {} not found in store",
                    face_id
                ))
            })?;
            let outer = loop_store.get(face.outer_loop).ok_or_else(|| {
                MathError::InvalidParameter(format!(
                    "Shell::edges: face {} outer_loop {} not found",
                    face_id, face.outer_loop
                ))
            })?;
            for &eid in &outer.edges {
                out.insert(eid);
            }
            for &inner_loop_id in &face.inner_loops {
                if let Some(inner) = loop_store.get(inner_loop_id) {
                    for &eid in &inner.edges {
                        out.insert(eid);
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn volume(
        &mut self,
        face_store: &mut FaceStore,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        surface_store: &SurfaceStore,
        tolerance: Tolerance,
    ) -> MathResult<f64> {
        self.invalidate_mass_cache_if_coarser(tolerance);
        let value = {
            let props = self.compute_mass_properties(
                face_store,
                loop_store,
                vertex_store,
                edge_store,
                &CurveStore::new(),
                surface_store,
                1.0, // Unit density
            )?;
            props.volume.ok_or(MathError::InvalidParameter(
                "Shell is not closed".to_string(),
            ))?
        };
        // Record the precision the cached value was computed at so a
        // subsequent call at a tighter tolerance re-runs the integration.
        self.cached_mass_props_tolerance = Some(tolerance.distance());
        Ok(value)
    }

    pub fn surface_area(
        &mut self,
        face_store: &mut FaceStore,
        loop_store: &mut LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
        surface_store: &SurfaceStore,
        tolerance: Tolerance,
    ) -> MathResult<f64> {
        self.invalidate_mass_cache_if_coarser(tolerance);
        let area = {
            let props = self.compute_mass_properties(
                face_store,
                loop_store,
                vertex_store,
                edge_store,
                &CurveStore::new(),
                surface_store,
                1.0,
            )?;
            props.surface_area
        };
        self.cached_mass_props_tolerance = Some(tolerance.distance());
        Ok(area)
    }

    /// Drop the cached mass properties when the cache was computed at a
    /// looser tolerance than the caller now requests. Without this,
    /// repeated calls with progressively tighter tolerances would all
    /// return the first (coarse) result — a silent precision regression
    /// that callers like solid mass-property aggregation rely on
    /// avoiding.
    fn invalidate_mass_cache_if_coarser(&mut self, requested: Tolerance) {
        let req = requested.distance();
        if let Some(cached) = self.cached_mass_props_tolerance {
            if req < cached {
                self.cached_mass_props = None;
                self.cached_mass_props_tolerance = None;
            }
        }
    }

    pub fn bounding_box(
        &mut self,
        face_store: &FaceStore,
        loop_store: &LoopStore,
        vertex_store: &VertexStore,
        edge_store: &EdgeStore,
    ) -> MathResult<(Point3, Point3)> {
        let stats = self.compute_stats(face_store, loop_store, edge_store, vertex_store)?;
        Ok((stats.bbox_min, stats.bbox_max))
    }
}

/// Shell storage with efficient queries
#[derive(Debug)]
pub struct ShellStore {
    /// Shell data
    shells: Vec<Shell>,
    /// Face to shells mapping
    face_to_shells: HashMap<FaceId, Vec<ShellId>>,
    /// Closed shells
    closed_shells: HashSet<ShellId>,
    /// Next available ID
    next_id: ShellId,
    /// Statistics
    pub stats: ShellStoreStats,
}

#[derive(Debug, Default, Clone)]
pub struct ShellStoreStats {
    pub total_created: u64,
    pub total_deleted: u64,
    pub validation_time_ms: u64,
    pub healing_operations: u64,
}

impl ShellStore {
    /// The id the next shell added will get (document-stable ids: the
    /// store's allocation cursor).
    pub fn allocation_next_id(&self) -> ShellId {
        self.next_id
    }

    /// Raise the allocation cursor to `to`; never lowers it, so an id once
    /// handed out is never handed out again. Ids are positions in this
    /// store, so the gap is filled with dead slots -- exactly what a removal
    /// leaves -- and the next add lands at `to`.
    pub fn raise_allocation_next_id(&mut self, to: ShellId) {
        while self.shells.len() < to as usize {
            self.shells
                .push(Shell::new(INVALID_SHELL_ID, ShellType::Open));
        }
        self.next_id = self.next_id.max(to);
    }

    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            shells: Vec::with_capacity(capacity),
            face_to_shells: HashMap::new(),
            closed_shells: HashSet::new(),
            next_id: 0,
            stats: ShellStoreStats::default(),
        }
    }

    /// Deep copy of this store for the F2-δ ModelSnapshot primitive.
    /// All sub-stores derive `Clone`. The `Shell::cached_mass_props`
    /// inside each cloned shell is preserved verbatim — restoring a
    /// snapshot brings back the cached value, matching the
    /// "operation never happened" invariant.
    pub(crate) fn deep_copy(&self) -> Self {
        Self {
            shells: self.shells.clone(),
            face_to_shells: self.face_to_shells.clone(),
            closed_shells: self.closed_shells.clone(),
            next_id: self.next_id,
            stats: self.stats.clone(),
        }
    }

    /// Add shell with MAXIMUM SPEED - no DashMap operations
    #[inline(always)]
    pub fn add(&mut self, mut shell: Shell) -> ShellId {
        shell.id = self.next_id;

        // FAST PATH: Skip expensive DashMap operations
        // The face_to_shells DashMap operations are too expensive for primitive creation

        // Keep only simple operations
        if shell.is_closed() {
            self.closed_shells.insert(shell.id);
        }

        self.shells.push(shell);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// Add shell with full indexing (use when queries are needed)
    pub fn add_with_indexing(&mut self, mut shell: Shell) -> ShellId {
        shell.id = self.next_id;

        // Update indices - expensive DashMap operations
        for &face_id in &shell.faces {
            self.face_to_shells
                .entry(face_id)
                .or_default()
                .push(shell.id);
        }

        if shell.is_closed() {
            self.closed_shells.insert(shell.id);
        }

        self.shells.push(shell);
        self.next_id += 1;
        self.stats.total_created += 1;

        self.next_id - 1
    }

    /// The single definition of "does this shell id currently exist". `get`,
    /// `get_mut` and `iter` all route through this — see the parity comment
    /// on `EdgeStore::get` (Task #89) for why a second, divergent liveness
    /// check at each accessor is the bug, not the fix.
    #[inline(always)]
    pub fn is_live(&self, id: ShellId) -> bool {
        self.shells
            .get(id as usize)
            .is_some_and(|s| s.id != INVALID_SHELL_ID)
    }

    #[inline(always)]
    pub fn get(&self, id: ShellId) -> Option<&Shell> {
        if self.is_live(id) {
            self.shells.get(id as usize)
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn get_mut(&mut self, id: ShellId) -> Option<&mut Shell> {
        if self.is_live(id) {
            self.shells.get_mut(id as usize)
        } else {
            None
        }
    }

    /// Remove a shell from the store
    pub fn remove(&mut self, id: ShellId) -> Option<Shell> {
        let idx = id as usize;
        if idx < self.shells.len() {
            let shell = self.shells.get(idx).cloned();

            if let Some(ref s) = shell {
                // Remove from face indices
                for &face_id in &s.faces {
                    if let Some(shells) = self.face_to_shells.get_mut(&face_id) {
                        shells.retain(|&sid| sid != id);
                    }
                }

                // Remove from closed shells set
                self.closed_shells.remove(&id);

                // Mark as deleted
                self.shells[idx] = Shell::new(INVALID_SHELL_ID, ShellType::Open);
                self.stats.total_deleted += 1;
            }

            shell
        } else {
            None
        }
    }

    /// Iterate over all shells
    pub fn iter(&self) -> impl Iterator<Item = (ShellId, &Shell)> + '_ {
        self.shells
            .iter()
            .enumerate()
            .filter(move |(idx, _)| self.is_live(*idx as ShellId))
            .map(|(idx, s)| (idx as ShellId, s))
    }

    #[inline]
    pub fn shells_with_face(&self, face_id: FaceId) -> &[ShellId] {
        self.face_to_shells
            .get(&face_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Replace `original` with `sub_faces` inside `shell_id` AND
    /// update the `face_to_shells` index so callers that rely on
    /// `shells_with_face` see the new mapping.
    ///
    /// This is the store-level entry point for the F7 imprint
    /// pipeline. Going through it (rather than calling
    /// `Shell::replace_face_with_partition` directly through a
    /// `get_mut` borrow) is what keeps the index reliable across
    /// face-splitting operations.
    ///
    /// Returns `true` on success. Returns `false` if `shell_id` does
    /// not resolve or `original` was not actually in the shell —
    /// matches `Shell::replace_face_with_partition`'s no-op contract.
    pub fn replace_face_with_partition(
        &mut self,
        shell_id: ShellId,
        original: FaceId,
        sub_faces: &[FaceId],
    ) -> bool {
        let Some(shell) = self.shells.get_mut(shell_id as usize) else {
            return false;
        };
        if !shell.replace_face_with_partition(original, sub_faces) {
            return false;
        }
        // Index maintenance: drop `original`'s entry for this shell;
        // append `shell_id` to every sub-face's entry. Entries for
        // shells that never registered (fast `add` path) stay empty,
        // which is consistent with their pre-call state.
        if let Some(shells) = self.face_to_shells.get_mut(&original) {
            shells.retain(|&sid| sid != shell_id);
            if shells.is_empty() {
                self.face_to_shells.remove(&original);
            }
        }
        for &sub in sub_faces {
            let entry = self.face_to_shells.entry(sub).or_default();
            if !entry.contains(&shell_id) {
                entry.push(shell_id);
            }
        }
        true
    }

    #[inline]
    pub fn closed_shells(&self) -> impl Iterator<Item = ShellId> + '_ {
        self.closed_shells.iter().copied()
    }

    /// Find shells that share edges
    pub fn find_adjacent_shells(&self, shell_id: ShellId) -> Vec<ShellId> {
        let mut adjacent = HashSet::new();

        if let Some(shell) = self.get(shell_id) {
            for &face_id in &shell.faces {
                for &other_shell_id in self.shells_with_face(face_id) {
                    if other_shell_id != shell_id {
                        adjacent.insert(other_shell_id);
                    }
                }
            }
        }

        adjacent.into_iter().collect()
    }

    /// Number of live shells — agrees with `iter().count()` by
    /// construction (same `is_live` predicate). O(slot_count); `remove`
    /// has no double-remove guard, so a cached live counter derived
    /// from `stats.total_deleted` would silently double-decrement —
    /// not used for that reason.
    #[inline]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// True if there are no live shells.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// Backing-slot extent (includes tombstoned/removed slots). Callers
    /// that want "how many live shells" must use [`ShellStore::len`], not
    /// this — it is capacity/allocation-extent, not liveness.
    #[inline(always)]
    pub fn slot_count(&self) -> usize {
        self.shells.len()
    }
}

impl Default for ShellStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod replace_face_partition_tests {
    use super::*;

    /// Build a Shell containing the four face IDs `[10, 20, 30, 40]`.
    fn shell_with_four_faces() -> Shell {
        let mut s = Shell::new(0, ShellType::Open);
        s.add_face(10);
        s.add_face(20);
        s.add_face(30);
        s.add_face(40);
        s
    }

    #[test]
    fn shell_replace_face_with_partition_swaps_in_place() {
        let mut s = shell_with_four_faces();
        let ok = s.replace_face_with_partition(20, &[200, 201, 202]);
        assert!(ok);
        // `20` is gone, three sub-faces appended.
        assert_eq!(s.face_count(), 6);
        assert!(s.find_face(20).is_none());
        assert!(s.find_face(200).is_some());
        assert!(s.find_face(201).is_some());
        assert!(s.find_face(202).is_some());
        // Surviving siblings stay.
        assert!(s.find_face(10).is_some());
        assert!(s.find_face(30).is_some());
        assert!(s.find_face(40).is_some());
    }

    #[test]
    fn shell_replace_face_with_partition_missing_face_is_noop() {
        let mut s = shell_with_four_faces();
        let ok = s.replace_face_with_partition(999, &[100, 101]);
        assert!(!ok);
        // Untouched on no-op — must not silently grow the shell.
        assert_eq!(s.face_count(), 4);
        assert!(s.find_face(100).is_none());
        assert!(s.find_face(101).is_none());
    }

    #[test]
    fn shell_replace_face_with_partition_empty_sub_faces_just_removes() {
        // Edge case: `sub_faces` empty means the imprint produced no
        // surviving regions. The shell loses the original face and
        // gains nothing — a "consume" operation.
        let mut s = shell_with_four_faces();
        let ok = s.replace_face_with_partition(30, &[]);
        assert!(ok);
        assert_eq!(s.face_count(), 3);
        assert!(s.find_face(30).is_none());
    }

    #[test]
    fn store_replace_face_with_partition_maintains_face_to_shells_index() {
        let mut store = ShellStore::new();
        // Register two shells with indexing so `face_to_shells` is
        // populated. (The fast `add` path skips index maintenance —
        // covered separately by `fast_add_then_replace_seeds_index`.)
        let mut s_a = Shell::new(0, ShellType::Closed);
        s_a.add_face(10);
        s_a.add_face(20);
        let shell_a = store.add_with_indexing(s_a);

        let mut s_b = Shell::new(0, ShellType::Open);
        s_b.add_face(20); // 20 shared across the two shells.
        s_b.add_face(30);
        let shell_b = store.add_with_indexing(s_b);

        // Sanity: pre-replace, face 20 → {shell_a, shell_b}.
        let pre = store.shells_with_face(20);
        assert!(pre.contains(&shell_a) && pre.contains(&shell_b));

        // Replace face 20 in shell_a with sub-faces 200, 201.
        let ok = store.replace_face_with_partition(shell_a, 20, &[200, 201]);
        assert!(ok);

        // After: face 20 → only shell_b; sub-faces → {shell_a}.
        let post_20 = store.shells_with_face(20);
        assert_eq!(post_20, &[shell_b]);
        assert_eq!(store.shells_with_face(200), &[shell_a]);
        assert_eq!(store.shells_with_face(201), &[shell_a]);

        // Shell_a's face list reflects the swap.
        let sa = store.get(shell_a).expect("shell_a still resolves");
        assert!(sa.find_face(20).is_none());
        assert!(sa.find_face(200).is_some());
        assert!(sa.find_face(201).is_some());
        // Shell_b untouched.
        let sb = store.get(shell_b).expect("shell_b still resolves");
        assert!(sb.find_face(20).is_some());
    }

    #[test]
    fn store_replace_face_with_partition_drops_empty_index_entry() {
        let mut store = ShellStore::new();
        let mut s = Shell::new(0, ShellType::Open);
        s.add_face(50);
        let shell_id = store.add_with_indexing(s);

        let ok = store.replace_face_with_partition(shell_id, 50, &[500]);
        assert!(ok);
        // After replacing the sole shell that referenced face 50, its
        // index entry should be gone (not left as an empty Vec) so
        // `shells_with_face(50)` returns an empty slice via the
        // unwrap_or branch.
        assert_eq!(store.shells_with_face(50), &[] as &[ShellId]);
        assert_eq!(store.shells_with_face(500), &[shell_id]);
    }

    #[test]
    fn store_replace_face_with_partition_unknown_shell_is_noop() {
        let mut store = ShellStore::new();
        let mut s = Shell::new(0, ShellType::Open);
        s.add_face(10);
        let _ = store.add_with_indexing(s);
        // ShellId 999 doesn't exist.
        let ok = store.replace_face_with_partition(999, 10, &[100]);
        assert!(!ok);
        // Index untouched.
        assert_eq!(store.shells_with_face(100), &[] as &[ShellId]);
    }

    #[test]
    fn fast_add_then_replace_seeds_index_for_sub_faces() {
        // The fast `add` path skips index maintenance — so pre-replace
        // the face_to_shells entry for the original face is empty even
        // though the shell does contain it. The replacement still has
        // to register the sub-faces (so future `shells_with_face` calls
        // are reliable) AND must not crash on the missing original-face
        // entry.
        let mut store = ShellStore::new();
        let mut s = Shell::new(0, ShellType::Open);
        s.add_face(10);
        let shell_id = store.add(s);
        // Sanity: fast path means no entry yet.
        assert_eq!(store.shells_with_face(10), &[] as &[ShellId]);

        let ok = store.replace_face_with_partition(shell_id, 10, &[100, 101]);
        assert!(ok);
        // Sub-faces now indexed.
        assert_eq!(store.shells_with_face(100), &[shell_id]);
        assert_eq!(store.shells_with_face(101), &[shell_id]);
        // Original-face entry stays empty (was never populated).
        assert_eq!(store.shells_with_face(10), &[] as &[ShellId]);
    }
}

// #[cfg(test)]
// mod tests {
//     use super::*;
//
//     #[test]
//     fn test_shell_type() {
//         let shell = Shell::new(0, ShellType::Closed);
//         assert!(shell.is_closed());
//         assert_eq!(shell.shell_type, ShellType::Closed);
//     }
//
//     #[test]
//     fn test_edge_connectivity() {
//         let conn = EdgeConnectivity {
//             faces: vec![(0, true), (1, false)],
//             is_manifold: true,
//             is_boundary: false,
//             is_non_manifold: false,
//         };
//
//         assert!(conn.is_manifold);
//         assert!(!conn.is_boundary);
//         assert_eq!(conn.faces.len(), 2);
//     }
//
//     #[test]
//     fn test_shell_stats() {
//         let stats = ShellStats {
//             face_count: 6,
//             edge_count: 12,
//             vertex_count: 8,
//             boundary_edge_count: 0,
//             non_manifold_edge_count: 0,
//             euler_characteristic: 2,
//             genus: Some(0),
//             bbox_min: Point3::ZERO,
//             bbox_max: Point3::new(1.0, 1.0, 1.0),
//         };
//
//         // Cube has Euler characteristic 2
//         assert_eq!(stats.euler_characteristic, 2);
//         assert_eq!(stats.genus, Some(0));
//     }
//
//     #[test]
//     fn test_healing_options() {
//         let options = HealingOptions::default();
//         assert_eq!(options.max_gap, 0.001);
//         assert!(!options.allow_non_manifold);
//     }
// }

#[cfg(test)]
mod shell_store_liveness_tests {
    use super::*;

    /// Regression lock for BUG 1: `len()`/`is_empty()` must agree with
    /// `iter().count()` even after removals leave tombstoned slots
    /// behind. Before the fix, `len()` read `self.shells.len()` (the
    /// raw backing Vec, tombstones included) while `iter()` filtered
    /// them out via `is_live` — the two disagreed after any `remove`.
    #[test]
    fn len_agrees_with_iter_count_after_removals() {
        let mut store = ShellStore::new();
        let ids: Vec<ShellId> = (0..5)
            .map(|_| store.add(Shell::new(0, ShellType::Open)))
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
