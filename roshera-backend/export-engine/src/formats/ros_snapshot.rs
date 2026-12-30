//! Serializable snapshot of B-Rep model for ROS format
//!
//! Since BRepModel uses DashMap for concurrent access, we need a
//! serializable representation for export/import

use super::Reading;
use geometry_engine::math::{Point3, Vector3};
use geometry_engine::operations::boolean_general::{SolvedBranch, StoredBranch};
use geometry_engine::primitives::{
    blending_surfaces::{CubicG2Blend, G2BlendingSurface, QuarticG2Blend},
    curve::{
        Arc as GeoArc, Circle as GeoCircle, Curve, Line as GeoLine, NurbsCurve as GeoNurbsCurve,
        ParameterRange,
    },
    edge::{Edge, EdgeOrientation},
    face::{Face, FaceOrientation},
    fillet_surfaces::{CylindricalFillet, SphericalFillet, ToroidalFillet, VariableRadiusFillet},
    helicoid::Helicoid,
    r#loop::{Loop, LoopType},
    shell::{Shell, ShellType as GeoShellType},
    solid::Solid,
    surface::{
        Cone as GeoCone, Cylinder as GeoCylinder, GeneralNurbsSurface, Plane as GeoPlane,
        RuledSurface, Sphere as GeoSphere, Surface, SurfaceOfRevolution as GeoSurfaceOfRevolution,
        Torus as GeoTorus,
    },
    topology_builder::BRepModel,
};
use serde::{Deserialize, Serialize};
use shared_types::ExportError;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Serializable snapshot of a B-Rep model
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BRepSnapshot {
    /// Vertices with their IDs
    pub vertices: Vec<(Uuid, VertexData)>,

    /// Curves with their IDs  
    pub curves: Vec<(Uuid, CurveData)>,

    /// Edges with their IDs
    pub edges: Vec<(Uuid, EdgeData)>,

    /// Loops with their IDs
    pub loops: Vec<(Uuid, LoopData)>,

    /// Faces with their IDs
    pub faces: Vec<(Uuid, FaceData)>,

    /// Surfaces with their IDs
    pub surfaces: Vec<(Uuid, SurfaceData)>,

    /// Shells with their IDs
    pub shells: Vec<(Uuid, ShellData)>,

    /// Solids with their IDs
    pub solids: Vec<(Uuid, SolidData)>,

    /// Metadata
    pub metadata: BRepMetadata,
}

/// Serializable vertex data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertexData {
    pub position: [f64; 3],
    pub tolerance: f64,
}

/// Serializable curve data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CurveData {
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
        /// The direction from the centre to where the curve starts. Files
        /// written before it was kept read as they did: from the kernel's own
        /// direction for the normal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<[f64; 3]>,
    },
    Arc {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        /// The direction the angles are measured from; where it is missing
        /// (an older file), the kernel's own for the normal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<[f64; 3]>,
    },
    BSpline {
        control_points: Vec<[f64; 3]>,
        knots: Vec<f64>,
        degree: u32,
    },
    Nurbs {
        control_points: Vec<[f64; 3]>,
        weights: Vec<f64>,
        knots: Vec<f64>,
        degree: u32,
    },
    /// `center + major·cos t·major_dir + minor·sin t·(normal × major_dir)`,
    /// `t` in `[0, 2π]` -- the kernel's `Ellipse` and STEP's `ELLIPSE` alike.
    Ellipse {
        center: [f64; 3],
        normal: [f64; 3],
        major_dir: [f64; 3],
        major: f64,
        minor: f64,
        /// The stretch of `t` the curve is: an arc of it, or one that starts
        /// elsewhere. Missing (an older file): `[0, 2π]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// A branch of two surfaces' intersection that no closed form holds (the
    /// kernel's `SolvedBranch`): the surfaces and the points it is solved
    /// between, from which it is proved again on the way in. `fitted` is the
    /// spline for a format that has no such curve (STEP) and for a reader
    /// that cannot prove it.
    Solved {
        surfaces: Box<[SurfaceData; 2]>,
        stations: Vec<[f64; 3]>,
        along: [f64; 3],
        ring: bool,
        scale: f64,
        range: [f64; 2],
        closed: bool,
        reversed: bool,
        fitted: Box<CurveData>,
    },
}

/// Serializable edge data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeData {
    pub start_vertex: Uuid,
    pub end_vertex: Uuid,
    pub curve: Option<Uuid>,
    pub orientation: bool,
    /// The stretch of its curve the edge is; where it is missing (an older
    /// file), the curve's `[0, 1]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
}

/// Serializable loop data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopData {
    pub edges: Vec<Uuid>,
    pub orientations: Vec<bool>,
    pub is_outer: bool,
}

/// Serializable face data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceData {
    pub surface: Option<Uuid>,
    pub outer_loop: Option<Uuid>,
    pub inner_loops: Vec<Uuid>,
    pub orientation: bool,
    /// A point inside the face, where the kernel recorded one: on a surface
    /// that closes on itself the loops alone do not say which side it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interior: Option<[f64; 3]>,
}

/// Serializable surface data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SurfaceData {
    Plane {
        origin: [f64; 3],
        normal: [f64; 3],
    },
    // Each analytic surface carries its FRAME -- the `u = 0` reference
    // direction (and a sphere its pole axis) -- so the chart a writer emits
    // is the kernel's own: every pcurve is computed in the kernel's chart, and
    // a frame re-derived on the way out (`[1, 0, 0]` projected) rotated them
    // against the written surface (a blister tray's torus fillet read back as
    // the whole torus, 2026-12-10). `None` in snapshots written before.
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        #[serde(default)]
        ref_dir: Option<[f64; 3]>,
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
        #[serde(default)]
        axis: Option<[f64; 3]>,
        #[serde(default)]
        ref_dir: Option<[f64; 3]>,
    },
    Cone {
        apex: [f64; 3],
        axis: [f64; 3],
        half_angle: f64,
        #[serde(default)]
        ref_dir: Option<[f64; 3]>,
    },
    Torus {
        center: [f64; 3],
        axis: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
        #[serde(default)]
        ref_dir: Option<[f64; 3]>,
    },
    BSpline {
        control_points: Vec<Vec<[f64; 3]>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: u32,
        degree_v: u32,
    },
    Nurbs {
        control_points: Vec<Vec<[f64; 3]>>,
        weights: Vec<Vec<f64>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: u32,
        degree_v: u32,
    },
    /// A surface of revolution: a profile curve revolved about an axis. Exported
    /// as a STEP `SURFACE_OF_REVOLUTION` (exact, smooth) rather than the degree-1
    /// grid fallback that faceted revolved parts (the FreeCAD nozzle issue).
    SurfaceOfRevolution {
        axis_origin: [f64; 3],
        axis_direction: [f64; 3],
        profile: CurveData,
        angle: f64,
    },
    /// A surface the exporter could not represent as any exact analytic
    /// or swept form it recognizes (e.g. a `SphericalFillet`/
    /// `ToroidalFillet`/`VariableRadiusFillet` blend, a G2 blending
    /// surface, or a non-swept `RuledSurface`). The geometry is a
    /// bilinear (degree 1x1) sampling of the ORIGINAL surface over its
    /// parameter domain — a lossy approximation, not an authored
    /// control net. `source_type` names the kernel `Surface`
    /// implementor that produced it so a reader can tell approximated
    /// faces from authored `BSpline`/`Nurbs` geometry instead of
    /// silently trusting a sampled grid as if it were exact design
    /// intent.
    Approximated {
        source_type: String,
        control_points: Vec<Vec<[f64; 3]>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        degree_u: u32,
        degree_v: u32,
    },
}

/// Serializable shell data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellData {
    pub faces: Vec<Uuid>,
    pub is_closed: bool,
    pub shell_type: ShellType,
}

/// Shell type
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ShellType {
    Open,
    Closed,
    Compound,
}

/// Serializable solid data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidData {
    /// Outer boundary first, then VOID shells (cavities).
    pub shells: Vec<Uuid>,
    pub feature_type: Option<String>,
    /// Disjoint SIBLING BODIES of this solid (`Solid::peer_shells`) — material,
    /// not cavities. Kept in their own list rather than appended to `shells`
    /// because everything downstream reads `shells[1..]` as voids; a peer
    /// landing there would be exported as a hollow, i.e. a lie in the file.
    ///
    /// `#[serde(default)]` so snapshots written before this field existed load
    /// with no peers, which is exactly what those files recorded.
    #[serde(default)]
    pub peer_shells: Vec<Uuid>,
}

/// B-Rep metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BRepMetadata {
    /// Creation timestamp
    pub created_at: u64,

    /// Last modified timestamp
    pub modified_at: u64,

    /// Unit of measurement
    pub units: String,

    /// Tolerance value
    pub tolerance: f64,

    /// Additional properties
    pub properties: HashMap<String, serde_json::Value>,
}

impl BRepSnapshot {
    /// Create a new empty snapshot
    pub fn new() -> Self {
        Self {
            vertices: Vec::new(),
            curves: Vec::new(),
            edges: Vec::new(),
            loops: Vec::new(),
            faces: Vec::new(),
            surfaces: Vec::new(),
            shells: Vec::new(),
            solids: Vec::new(),
            metadata: BRepMetadata {
                created_at: ros_format::current_time_ms(),
                modified_at: ros_format::current_time_ms(),
                units: "millimeters".to_string(),
                tolerance: 1e-6,
                properties: HashMap::new(),
            },
        }
    }

    /// Convert from BRepModel to snapshot — extracts all topology and geometry.
    ///
    /// Fails with a typed [`ExportError`] naming the offending face's
    /// surface when a face's surface cannot be sampled at all (a
    /// `point_at` failure at some parameter — a genuinely unrepresentable
    /// surface, not merely one lacking an exact analytic/swept form: those
    /// still export via the tagged `SurfaceData::Approximated` sampling
    /// fallback).
    pub fn from_model(model: &BRepModel) -> Result<Self, ExportError> {
        let mut snapshot = Self::new();

        // ── Vertices ──
        for (vid, vertex) in model.vertices.iter() {
            let uuid = id_to_uuid(vid as u64);
            snapshot.vertices.push((
                uuid,
                VertexData {
                    position: vertex.position,
                    tolerance: vertex.tolerance,
                },
            ));
        }

        // ── Curves ──
        let mut own_parameter: HashSet<u32> = HashSet::new();
        for (cid, curve) in model.curves.iter() {
            let uuid = id_to_uuid(cid as u64);
            let curve_data = extract_curve_data(curve);
            if keeps_its_parameter(curve, &curve_data) {
                own_parameter.insert(cid);
            }
            snapshot.curves.push((uuid, curve_data));
        }

        // ── Edges ──
        for (eid, edge) in model.edges.iter() {
            let uuid = id_to_uuid(eid as u64);
            snapshot.edges.push((
                uuid,
                EdgeData {
                    start_vertex: id_to_uuid(edge.start_vertex as u64),
                    end_vertex: id_to_uuid(edge.end_vertex as u64),
                    curve: Some(id_to_uuid(edge.curve_id as u64)),
                    orientation: matches!(edge.orientation, EdgeOrientation::Forward),
                    range: own_parameter
                        .contains(&edge.curve_id)
                        .then_some([edge.param_range.start, edge.param_range.end]),
                },
            ));
        }

        // ── Loops ──
        for (lid, loop_) in model.loops.iter() {
            let uuid = id_to_uuid(lid as u64);
            snapshot.loops.push((
                uuid,
                LoopData {
                    edges: loop_
                        .edges
                        .iter()
                        .map(|&eid| id_to_uuid(eid as u64))
                        .collect(),
                    orientations: loop_.orientations.clone(),
                    is_outer: matches!(loop_.loop_type, LoopType::Outer),
                },
            ));
        }

        // ── Surfaces ──
        // SurfaceStore.get(id) is the reliable accessor (iter() depends on type_map)
        for sid in 0..model.surfaces.len() as u32 {
            if let Some(surface) = model.surfaces.get(sid) {
                let uuid = id_to_uuid(sid as u64);
                let surface_data = extract_surface_data(surface)?;
                snapshot.surfaces.push((uuid, surface_data));
            }
        }

        // ── Faces ──
        for (fid, face) in model.faces.iter() {
            let uuid = id_to_uuid(fid as u64);
            snapshot.faces.push((
                uuid,
                FaceData {
                    surface: Some(id_to_uuid(face.surface_id as u64)),
                    outer_loop: Some(id_to_uuid(face.outer_loop as u64)),
                    inner_loops: face
                        .inner_loops
                        .iter()
                        .map(|&lid| id_to_uuid(lid as u64))
                        .collect(),
                    orientation: matches!(face.orientation, FaceOrientation::Forward),
                    interior: model.cap_apex_hint.get(&fid).map(|p| [p.x, p.y, p.z]),
                },
            ));
        }

        // ── Shells ──
        for (shid, shell) in model.shells.iter() {
            let uuid = id_to_uuid(shid as u64);
            snapshot.shells.push((
                uuid,
                ShellData {
                    faces: shell
                        .faces
                        .iter()
                        .map(|&fid| id_to_uuid(fid as u64))
                        .collect(),
                    is_closed: matches!(shell.shell_type, GeoShellType::Closed),
                    shell_type: match shell.shell_type {
                        GeoShellType::Closed => ShellType::Closed,
                        GeoShellType::Open => ShellType::Open,
                        _ => ShellType::Open,
                    },
                },
            ));
        }

        // ── Solids ──
        for (sid, solid) in model.solids.iter() {
            let uuid = id_to_uuid(sid as u64);
            let mut shells = vec![id_to_uuid(solid.outer_shell as u64)];
            for &inner in &solid.inner_shells {
                shells.push(id_to_uuid(inner as u64));
            }
            // Peer bodies travel in their own list — see `SolidData::peer_shells`.
            let peer_shells: Vec<Uuid> = solid
                .peer_shells
                .iter()
                .map(|&p| id_to_uuid(p as u64))
                .collect();
            snapshot.solids.push((
                uuid,
                SolidData {
                    shells,
                    feature_type: solid.name.clone(),
                    peer_shells,
                },
            ));
        }

        Ok(snapshot)
    }

    /// Convert from snapshot to BRepModel (import path)
    /// Reconstruct a [`BRepModel`] from this snapshot — the inverse of
    /// [`Self::from_model`].
    ///
    /// The snapshot keys every entity by a deterministic source UUID (see
    /// [`id_to_uuid`]); the kernel stores mint their own fresh ids on
    /// insertion, so we build a UUID→new-id map per entity type and walk
    /// the topology in dependency order
    /// (vertices → curves → surfaces → edges → loops → faces → shells →
    /// solids), translating each reference through the maps. References
    /// that fail to resolve are an operation's leavings, which belong to no
    /// solid, and are left out; a solid any part of which cannot be built is
    /// refused, never built without it -- unless it is read by the
    /// [`Reading::First`] rules, which left out both that and further bodies.
    pub fn to_model(&self, by: Reading) -> Result<BRepModel, ExportError> {
        use geometry_engine::primitives::r#loop::LoopType;

        let mut model = BRepModel::new();

        let pt = |a: [f64; 3]| Point3::new(a[0], a[1], a[2]);
        let vec = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);

        // ── Vertices ── (no dependencies)
        let mut vmap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, v) in &self.vertices {
            let id = model.vertices.add_unchecked_with_tolerance(
                v.position[0],
                v.position[1],
                v.position[2],
                v.tolerance,
            );
            vmap.insert(*uuid, id);
        }

        // ── Curves ──
        let mut cmap: HashMap<Uuid, u32> = HashMap::new();
        // Solved branches not believed and read as splines: another parameter.
        let mut refitted: HashSet<u32> = HashSet::new();
        for (uuid, c) in &self.curves {
            if let Some(curve) = build_curve_from_data(c) {
                let other = matches!(c, CurveData::Solved { .. })
                    && curve.as_any().downcast_ref::<SolvedBranch>().is_none();
                let id = model.curves.add(curve);
                if other {
                    refitted.insert(id);
                }
                cmap.insert(*uuid, id);
            }
        }

        // ── Surfaces ──
        let mut smap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, s) in &self.surfaces {
            let surface = build_surface_from_data(s);
            if let Some(surface) = surface {
                let id = model.surfaces.add(surface);
                smap.insert(*uuid, id);
            }
        }

        // ── Edges ── (depend on vertices + curves)
        let mut emap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, e) in &self.edges {
            let (Some(&start), Some(&end)) = (vmap.get(&e.start_vertex), vmap.get(&e.end_vertex))
            else {
                continue;
            };
            let curve_id = match e.curve.and_then(|c| cmap.get(&c).copied()) {
                Some(c) => c,
                None => continue,
            };
            // No edge runs from its last parameter back to its first, and one
            // that is not there is missed by the solid it belongs to.
            if e.range.is_some_and(|[a, b]| !(a <= b)) {
                continue;
            }
            let orientation = if e.orientation {
                EdgeOrientation::Forward
            } else {
                EdgeOrientation::Backward
            };
            // The edge's own part of its curve; the whole curve where the file
            // does not say, or the curve was read as another one.
            let range = e
                .range
                .filter(|_| !refitted.contains(&curve_id))
                .map(|[a, b]| ParameterRange::new(a, b))
                .or_else(|| model.curves.get(curve_id).map(|c| c.parameter_range()))
                .unwrap_or_else(ParameterRange::unit);
            let edge = Edge::new(0, start, end, curve_id, orientation, range);
            let id = model.edges.add(edge);
            emap.insert(*uuid, id);
        }

        // What was built without a part of it: harmless while no solid is
        // made of it.
        let mut partial: HashSet<(&str, Uuid)> = HashSet::new();

        // ── Loops ── (depend on edges)
        let mut lmap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, l) in &self.loops {
            let loop_type = if l.is_outer {
                LoopType::Outer
            } else {
                LoopType::Inner
            };
            let mut lp = Loop::with_capacity(0, loop_type, l.edges.len());
            for (i, edge_uuid) in l.edges.iter().enumerate() {
                if let Some(&eid) = emap.get(edge_uuid) {
                    let fwd = l.orientations.get(i).copied().unwrap_or(true);
                    lp.add_edge(eid, fwd);
                }
            }
            if lp.edges.len() != l.edges.len() || l.orientations.len() != l.edges.len() {
                partial.insert(("loop", *uuid));
            }
            let id = model.loops.add(lp);
            lmap.insert(*uuid, id);
        }

        // ── Faces ── (depend on surfaces + loops)
        let mut fmap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, f) in &self.faces {
            let surface_id = match f.surface.and_then(|s| smap.get(&s).copied()) {
                Some(s) => s,
                None => continue,
            };
            let outer_loop = match f.outer_loop.and_then(|l| lmap.get(&l).copied()) {
                Some(l) => l,
                None => continue,
            };
            let orientation = if f.orientation {
                FaceOrientation::Forward
            } else {
                FaceOrientation::Backward
            };
            let mut face = Face::new(0, surface_id, outer_loop, orientation);
            for inner_uuid in &f.inner_loops {
                if let Some(&lid) = lmap.get(inner_uuid) {
                    face.add_inner_loop(lid);
                }
            }
            let mut loops = f.outer_loop.iter().chain(&f.inner_loops);
            if loops.any(|l| !lmap.contains_key(l) || partial.contains(&("loop", *l))) {
                partial.insert(("face", *uuid));
            }
            let id = model.faces.add(face);
            if let Some([x, y, z]) = f.interior {
                model.cap_apex_hint.insert(id, Point3::new(x, y, z));
            }
            fmap.insert(*uuid, id);
        }

        // ── Shells ── (depend on faces)
        let mut shmap: HashMap<Uuid, u32> = HashMap::new();
        for (uuid, sh) in &self.shells {
            let shell_type = match sh.shell_type {
                ShellType::Closed => GeoShellType::Closed,
                ShellType::Open => GeoShellType::Open,
                ShellType::Compound => GeoShellType::Open,
            };
            let mut shell = Shell::new(0, shell_type);
            for face_uuid in &sh.faces {
                if let Some(&fid) = fmap.get(face_uuid) {
                    shell.add_face(fid);
                }
            }
            let mut faces = sh.faces.iter();
            if faces.any(|f| !fmap.contains_key(f) || partial.contains(&("face", *f))) {
                partial.insert(("shell", *uuid));
            }
            let id = model.shells.add(shell);
            shmap.insert(*uuid, id);
        }

        // ── Solids ── (depend on shells; shells[0] is the outer shell)
        for (at, (_uuid, sd)) in self.solids.iter().enumerate() {
            if by == Reading::First {
                let mut found = sd.shells.iter().filter_map(|u| shmap.get(u).copied());
                if let Some(outer) = found.next() {
                    let mut solid = Solid::new(0, outer);
                    found.for_each(|inner| solid.add_inner_shell(inner));
                    solid.name = sd.feature_type.clone();
                    model.solids.add(solid);
                }
                continue;
            }
            let whole = |shells: &[Uuid]| {
                shells
                    .iter()
                    .map(|u| {
                        shmap
                            .get(u)
                            .copied()
                            .filter(|_| !partial.contains(&("shell", *u)))
                    })
                    .collect::<Option<Vec<u32>>>()
            };
            let built = whole(&sd.shells).zip(whole(&sd.peer_shells));
            let Some((&[outer, ref hollows @ ..], peers)) =
                built.as_ref().map(|(s, p)| (s.as_slice(), p))
            else {
                return Err(ExportError::ExportFailed {
                    reason: format!(
                        "solid {at} of the file cannot be built whole: a shell, face, edge, \
                         curve or surface it is made of is missing or is not one"
                    ),
                });
            };
            let mut solid = Solid::new(0, outer);
            for &inner in hollows {
                solid.add_inner_shell(inner);
            }
            solid.peer_shells = peers.clone();
            solid.name = sd.feature_type.clone();
            model.solids.add(solid);
        }

        Ok(model)
    }
}

impl Default for BRepSnapshot {
    fn default() -> Self {
        Self::new()
    }
}

// ── Helper functions for model extraction ──

/// Convert a u32/u64 topology ID to a deterministic UUID (namespace-based)
///
/// `pub(crate)` so the STEP pcurve builder can key its parameter-curve map by
/// the SAME deterministic UUIDs the snapshot uses for edges/faces, letting the
/// writer look up a pcurve by the snapshot edge id without re-deriving the
/// mapping.
pub(crate) fn id_to_uuid(id: u64) -> Uuid {
    // Use a fixed namespace to make IDs deterministic and reversible
    let bytes = id.to_le_bytes();
    let mut uuid_bytes = [0u8; 16];
    // Namespace prefix "ROSHERA\0" + 8 bytes of ID
    uuid_bytes[0..8].copy_from_slice(b"ROSHERA\0");
    uuid_bytes[8..16].copy_from_slice(&bytes);
    Uuid::from_bytes(uuid_bytes)
}

/// Reconstruct a kernel surface from its serialized `SurfaceData`; `None`
/// where its numbers make no surface.
fn build_surface_from_data(s: &SurfaceData) -> Option<Box<dyn Surface>> {
    let pt = |a: [f64; 3]| Point3::new(a[0], a[1], a[2]);
    let vec = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
    match s {
        SurfaceData::Plane { origin, normal } => {
            GeoPlane::from_point_normal(pt(*origin), vec(*normal))
                .ok()
                .map(|p| Box::new(p) as Box<dyn Surface>)
        }
        // The stored frame, when there is one, re-seats the chart.
        SurfaceData::Cylinder {
            origin,
            axis,
            radius,
            ref_dir,
        } => GeoCylinder::new(pt(*origin), vec(*axis), *radius)
            .ok()
            .map(|mut c| {
                if let Some(r) = ref_dir {
                    c.ref_dir = vec(*r);
                }
                Box::new(c) as Box<dyn Surface>
            }),
        SurfaceData::Sphere {
            center,
            radius,
            axis,
            ref_dir,
        } => GeoSphere::new(pt(*center), *radius).ok().map(|mut s| {
            if let (Some(a), Some(r)) = (axis, ref_dir) {
                s.north_dir = vec(*a);
                s.ref_dir = vec(*r);
            }
            Box::new(s) as Box<dyn Surface>
        }),
        SurfaceData::Cone {
            apex,
            axis,
            half_angle,
            ref_dir,
        } => GeoCone::new(pt(*apex), vec(*axis), *half_angle)
            .ok()
            .map(|mut c| {
                if let Some(r) = ref_dir {
                    c.ref_dir = vec(*r);
                }
                Box::new(c) as Box<dyn Surface>
            }),
        SurfaceData::Torus {
            center,
            axis,
            major_radius,
            minor_radius,
            ref_dir,
        } => GeoTorus::new(pt(*center), vec(*axis), *major_radius, *minor_radius)
            .ok()
            .map(|mut t| {
                if let Some(r) = ref_dir {
                    t.ref_dir = vec(*r);
                }
                Box::new(t) as Box<dyn Surface>
            }),
        SurfaceData::BSpline {
            control_points,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        } => {
            let cps: Vec<Vec<Point3>> = control_points
                .iter()
                .map(|row| row.iter().map(|p| pt(*p)).collect())
                .collect();
            let weights: Vec<Vec<f64>> = cps.iter().map(|row| vec![1.0; row.len()]).collect();
            geometry_engine::math::nurbs::NurbsSurface::new(
                cps,
                weights,
                knots_u.clone(),
                knots_v.clone(),
                *degree_u as usize,
                *degree_v as usize,
            )
            .ok()
            .map(|nurbs| Box::new(GeneralNurbsSurface { nurbs }) as Box<dyn Surface>)
        }
        SurfaceData::Nurbs {
            control_points,
            weights,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        } => {
            let cps: Vec<Vec<Point3>> = control_points
                .iter()
                .map(|row| row.iter().map(|p| pt(*p)).collect())
                .collect();
            geometry_engine::math::nurbs::NurbsSurface::new(
                cps,
                weights.clone(),
                knots_u.clone(),
                knots_v.clone(),
                *degree_u as usize,
                *degree_v as usize,
            )
            .ok()
            .map(|nurbs| Box::new(GeneralNurbsSurface { nurbs }) as Box<dyn Surface>)
        }
        SurfaceData::SurfaceOfRevolution {
            axis_origin,
            axis_direction,
            profile,
            angle,
        } => build_curve_from_data(profile).and_then(|pc| {
            GeoSurfaceOfRevolution::new(pt(*axis_origin), vec(*axis_direction), pc, *angle)
                .ok()
                .map(|s| Box::new(s) as Box<dyn Surface>)
        }),
        // The kernel has no "this is a sampled approximation"
        // surface type to reconstruct into — `source_type` is
        // preserved in the FILE FORMAT so a reader of the raw
        // .ros/.step surfaces list can tell this face was
        // approximated, but a live in-memory model necessarily
        // represents it as the sampled grid geometry it is (the
        // same reconstruction `BSpline` already used above).
        SurfaceData::Approximated {
            control_points,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
            ..
        } => {
            let cps: Vec<Vec<Point3>> = control_points
                .iter()
                .map(|row| row.iter().map(|p| pt(*p)).collect())
                .collect();
            let weights: Vec<Vec<f64>> = cps.iter().map(|row| vec![1.0; row.len()]).collect();
            geometry_engine::math::nurbs::NurbsSurface::new(
                cps,
                weights,
                knots_u.clone(),
                knots_v.clone(),
                *degree_u as usize,
                *degree_v as usize,
            )
            .ok()
            .map(|nurbs| Box::new(GeneralNurbsSurface { nurbs }) as Box<dyn Surface>)
        }
    }
}

/// Extract curve parameters into serializable CurveData
/// Reconstruct a kernel curve from its serialized `CurveData`. Shared by the
/// curve-import loop and the surface-of-revolution profile reconstruction.
pub(crate) fn build_curve_from_data(c: &CurveData) -> Option<Box<dyn Curve>> {
    let pt = |a: [f64; 3]| Point3::new(a[0], a[1], a[2]);
    let vc = |a: [f64; 3]| Vector3::new(a[0], a[1], a[2]);
    match c {
        CurveData::Line { start, end } => Some(Box::new(GeoLine::new(pt(*start), pt(*end)))),
        CurveData::Circle {
            center,
            normal,
            radius,
            reference,
        } => match reference {
            Some(r) => {
                let center = pt(*center);
                GeoCircle::new_starting_at(center, vc(*normal), *radius, center + vc(*r))
            }
            None => GeoCircle::new(pt(*center), vc(*normal), *radius),
        }
        .ok()
        .map(|c| Box::new(c) as Box<dyn Curve>),
        CurveData::Arc {
            center,
            normal,
            radius,
            start_angle,
            end_angle,
            reference,
        } => match reference {
            Some(r) => GeoArc::with_x_axis(
                pt(*center),
                vc(*normal),
                vc(*r),
                *radius,
                *start_angle,
                *end_angle - *start_angle,
            ),
            None => GeoArc::new(
                pt(*center),
                vc(*normal),
                *radius,
                *start_angle,
                *end_angle - *start_angle,
            ),
        }
        .ok()
        .map(|a| Box::new(a) as Box<dyn Curve>),
        CurveData::BSpline {
            control_points,
            knots,
            degree,
        } => {
            let cps: Vec<Point3> = control_points.iter().map(|p| pt(*p)).collect();
            let weights = vec![1.0; cps.len()];
            GeoNurbsCurve::new(*degree as usize, cps, weights, knots.clone())
                .ok()
                .map(|n| Box::new(n) as Box<dyn Curve>)
        }
        CurveData::Nurbs {
            control_points,
            weights,
            knots,
            degree,
        } => {
            let cps: Vec<Point3> = control_points.iter().map(|p| pt(*p)).collect();
            GeoNurbsCurve::new(*degree as usize, cps, weights.clone(), knots.clone())
                .ok()
                .map(|n| Box::new(n) as Box<dyn Curve>)
        }
        CurveData::Ellipse {
            center,
            normal,
            major_dir,
            major,
            minor,
            range,
        } => {
            let x = vc(*major_dir);
            let y = vc(*normal).cross(&x);
            geometry_engine::primitives::curve::Ellipse::new(pt(*center), x, y, *major, *minor)
                .ok()
                .filter(|_| range.is_none_or(|[a, b]| a <= b))
                .map(|mut e| {
                    if let Some([start, end]) = *range {
                        e.range = ParameterRange { start, end };
                    }
                    Box::new(e) as Box<dyn Curve>
                })
        }
        CurveData::Solved {
            surfaces,
            stations,
            along,
            ring,
            scale,
            range,
            closed,
            reversed,
            fitted,
        } => {
            let [a, b] = &**surfaces;
            let stored = StoredBranch {
                stations: stations.iter().map(|p| pt(*p)).collect(),
                along: vc(*along),
                ring: *ring,
                scale: *scale,
                range: (range[0], range[1]),
                closed: *closed,
                reversed: *reversed,
            };
            build_surface_from_data(a)
                .zip(build_surface_from_data(b))
                .and_then(|(a, b)| SolvedBranch::from_stored([&*a, &*b], &stored))
                .map(|s| Box::new(s) as Box<dyn Curve>)
                .or_else(|| build_curve_from_data(fitted))
        }
    }
}

/// Whether `curve`, written by [`extract_curve_data`] as `written`, keeps its
/// own parameter, so that a range over it means the same when it is read back.
/// A solved branch on a surface no file holds is written as a spline fitted to
/// it, which has another.
fn keeps_its_parameter(curve: &dyn Curve, written: &CurveData) -> bool {
    use geometry_engine::primitives::curve::{Arc, Circle, Ellipse, Line, NurbsCurve};
    let any = curve.as_any();
    any.is::<Line>()
        || any.is::<Circle>()
        || any.is::<Arc>()
        || any.is::<Ellipse>()
        || any.is::<NurbsCurve>()
        || matches!(written, CurveData::Solved { .. })
}

pub(crate) fn extract_curve_data(curve: &dyn Curve) -> CurveData {
    use geometry_engine::primitives::curve::{Arc, Circle, Line, NurbsCurve};

    let any = curve.as_any();

    if let Some(line) = any.downcast_ref::<Line>() {
        return CurveData::Line {
            start: [line.start.x, line.start.y, line.start.z],
            end: [line.end.x, line.end.y, line.end.z],
        };
    }

    if let Some(circle) = any.downcast_ref::<Circle>() {
        let center = circle.center();
        let normal = circle.normal();
        let radius = circle.radius();
        return CurveData::Circle {
            center: [center.x, center.y, center.z],
            normal: [normal.x, normal.y, normal.z],
            radius,
            reference: circle
                .point_at(0.0)
                .ok()
                .and_then(|p| (p - center).normalize().ok())
                .map(|r| [r.x, r.y, r.z]),
        };
    }

    if let Some(arc) = any.downcast_ref::<Arc>() {
        // The STEP writer emits an arc as its *unbounded* basis CIRCLE; the
        // importer re-derives the trimmed extent as the CCW sweep from the edge's
        // start vertex to its end vertex ABOUT THE EMITTED NORMAL. That guess is
        // only correct when CCW(eval0 → eval1) about the stored normal follows the
        // arc's actual direction — but `arc.normal` can point the other way for a
        // fillet-band end-arc whose sweep the kernel stores CW about it, so a 90°
        // arc re-imports as its 270° complement (#42). Re-derive the emitted
        // normal straight from the geometry: `(P0−C) × (Pmid−C)` is the axis about
        // which the first half of the arc turns CCW, i.e. the orientation for
        // which CCW(P0 → P1) follows through the midpoint = the actual arc. This
        // is self-correcting regardless of how the kernel happened to store the
        // normal, and leaves already-correctly-oriented arcs unchanged. (The
        // importer additionally negates this for `same_sense = .F.` edges, so both
        // traversal senses reconstruct the same geometric arc.)
        let c = arc.center;
        let emit_normal = match (arc.evaluate(0.0), arc.evaluate(0.5)) {
            (Ok(p0), Ok(pm)) => {
                let v0 = p0.position - c;
                let vm = pm.position - c;
                v0.cross(&vm).normalize().unwrap_or_else(|_| arc.normal)
            }
            _ => arc.normal,
        };
        // About the opposite normal every angle runs the other way.
        let (n, way) = if emit_normal.dot(&arc.normal) < 0.0 {
            (-arc.normal, -1.0)
        } else {
            (arc.normal, 1.0)
        };
        return CurveData::Arc {
            center: [c.x, c.y, c.z],
            normal: [n.x, n.y, n.z],
            radius: arc.radius,
            start_angle: way * arc.start_angle,
            end_angle: way * (arc.start_angle + arc.sweep_angle),
            reference: Some([arc.x_axis.x, arc.x_axis.y, arc.x_axis.z]),
        };
    }

    if let Some(ellipse) = any.downcast_ref::<geometry_engine::primitives::curve::Ellipse>() {
        // Exactly, as STEP's ELLIPSE: its plane's normal is major × minor, so
        // `normal × major_dir` gives back the minor direction (the curve's
        // sense) on the way in.
        let (x, y) = (ellipse.major_axis, ellipse.minor_axis);
        let n = x.cross(&y);
        let c = ellipse.center;
        return CurveData::Ellipse {
            center: [c.x, c.y, c.z],
            normal: [n.x, n.y, n.z],
            major_dir: [x.x, x.y, x.z],
            major: ellipse.major_length,
            minor: ellipse.minor_length,
            range: Some([ellipse.range.start, ellipse.range.end]),
        };
    }

    if let Some(nurbs) = any.downcast_ref::<NurbsCurve>() {
        let cps: Vec<[f64; 3]> = nurbs
            .control_points
            .iter()
            .map(|p| [p.x, p.y, p.z])
            .collect();
        if nurbs.weights.iter().all(|&w| (w - 1.0).abs() < 1e-12) {
            // Non-rational — store as BSpline
            return CurveData::BSpline {
                control_points: cps,
                knots: nurbs.knots.clone(),
                degree: nurbs.degree as u32,
            };
        }
        return CurveData::Nurbs {
            control_points: cps,
            weights: nurbs.weights.clone(),
            knots: nurbs.knots.clone(),
            degree: nurbs.degree as u32,
        };
    }

    // Fallback: sample the curve as a polyline and store as a degree-1
    // B-spline. The knot vector MUST be a valid clamped vector sized to
    // the control-point count (`n + degree + 1`), NOT empty — an empty
    // knot vector serializes to `B_SPLINE_CURVE_WITH_KNOTS(…,(),())`,
    // which every conforming reader (Roshera's importer, OCCT/FreeCAD)
    // rejects, dropping the edge and tearing a topology gap. A degree-1
    // clamped uniform vector reproduces the sampled polyline exactly.
    //
    // First choice: the curve's own NURBS form, when it IS the curve (same
    // ends, every sample on it) -- exact, so nothing is approximated. Only a
    // curve without an exact NURBS form is sampled, and over its OWN domain:
    // sampled over t in [0, 1] an ellipse (domain [0, 2pi]) went out as its
    // first radian (a FreeCAD blister tray read back invalid, 2026-12-10).
    let range = curve.parameter_range();
    let nurbs = curve.to_nurbs();
    let scale = curve
        .point_at(range.start)
        .map(|p| p.to_vec().magnitude().max(1.0))
        .unwrap_or(1.0);
    let exact = {
        let nr = nurbs.parameter_range();
        let ends_match = match (
            curve.point_at(range.start),
            curve.point_at(range.end),
            nurbs.point_at(nr.start),
            nurbs.point_at(nr.end),
        ) {
            (Ok(a), Ok(b), Ok(c), Ok(d)) => {
                (a - c).magnitude() <= 1e-9 * scale && (b - d).magnitude() <= 1e-9 * scale
            }
            _ => false,
        };
        ends_match
            && (1..32).all(|i| {
                let t = range.start + (range.end - range.start) * i as f64 / 32.0;
                curve.point_at(t).ok().is_some_and(|p| {
                    nurbs
                        .closest_point(&p, geometry_engine::math::Tolerance::from_distance(1e-12))
                        .is_ok_and(|(_, q)| (q - p).magnitude() <= 1e-9 * scale)
                })
            })
    };
    let solved = any.downcast_ref::<SolvedBranch>();
    if exact && solved.is_none() {
        return spline_data(&nurbs);
    }
    // Second: a spline fitted to the curve closer than the file's own stated
    // uncertainty (a branch of two curved faces' intersection, which no spline
    // holds exactly). Its chords, 64 of them, strayed from the faces by a
    // thousand times that.
    if strays_at_most(curve, &nurbs, FITTED_WITHIN) {
        let fitted = spline_data(&nurbs);
        return solved
            .and_then(|b| solved_data(b, &fitted))
            .unwrap_or(fitted);
    }
    let n_samples = 64;
    let mut cps = Vec::with_capacity(n_samples + 1);
    for i in 0..=n_samples {
        let t = range.start + (range.end - range.start) * i as f64 / n_samples as f64;
        if let Ok(pt) = curve.point_at(t) {
            cps.push([pt.x, pt.y, pt.z]);
        }
    }
    let degree = 1;
    let knots = clamped_uniform_knots(cps.len(), degree);
    CurveData::BSpline {
        control_points: cps,
        knots,
        degree: degree as u32,
    }
}

/// How far a fitted spline may stray from the curve it is written for, in mm:
/// the uncertainty every STEP file written here states (`writer.rs`,
/// `UNCERTAINTY_MEASURE_WITH_UNIT`).
const FITTED_WITHIN: f64 = 1e-7;

/// A solved branch as it is written, with the spline fitted to it.
fn solved_data(branch: &SolvedBranch, fitted: &CurveData) -> Option<CurveData> {
    let ([a, b], own) = branch.stored()?;
    Some(CurveData::Solved {
        surfaces: Box::new([
            extract_surface_data(&*a).ok()?,
            extract_surface_data(&*b).ok()?,
        ]),
        stations: own.stations.iter().map(|p| [p.x, p.y, p.z]).collect(),
        along: [own.along.x, own.along.y, own.along.z],
        ring: own.ring,
        scale: own.scale,
        range: [own.range.0, own.range.1],
        closed: own.closed,
        reversed: own.reversed,
        fitted: Box::new(fitted.clone()),
    })
}

/// A spline as it is written.
fn spline_data(nurbs: &geometry_engine::primitives::curve::NurbsCurve) -> CurveData {
    CurveData::Nurbs {
        control_points: nurbs
            .control_points
            .iter()
            .map(|p| [p.x, p.y, p.z])
            .collect(),
        weights: nurbs.weights.clone(),
        knots: nurbs.knots.clone(),
        degree: nurbs.degree as u32,
    }
}

/// Whether `nurbs` keeps within `most` of `curve`: its ends are the curve's,
/// and four points between each two of its knots lie that near the curve.
fn strays_at_most(
    curve: &dyn Curve,
    nurbs: &geometry_engine::primitives::curve::NurbsCurve,
    most: f64,
) -> bool {
    const EACH: usize = 4;
    let (cr, nr) = (curve.parameter_range(), nurbs.parameter_range());
    let meets = |a: f64, b: f64| match (curve.point_at(a), nurbs.point_at(b)) {
        (Ok(p), Ok(q)) => (p - q).magnitude() <= most,
        _ => false,
    };
    if !(meets(cr.start, nr.start) && meets(cr.end, nr.end)) {
        return false;
    }
    let near = geometry_engine::math::Tolerance::from_distance(1e-12);
    let mut stops = vec![nr.start];
    stops.extend(nurbs.breakpoints());
    stops.push(nr.end);
    stops.windows(2).all(|w| {
        (1..=EACH).all(|i| {
            let [a, b] = *w else { return false };
            let t = a + (b - a) * i as f64 / (EACH + 1) as f64;
            nurbs.point_at(t).is_ok_and(|q| {
                curve
                    .closest_point(&q, near)
                    .is_ok_and(|(_, p)| (q - p).magnitude() <= most)
            })
        })
    })
}

/// Build a clamped, uniformly-spaced knot vector for a B-spline with
/// `n` control points and the given `degree`.
///
/// The returned vector has the schema-mandated length `n + degree + 1`:
/// the first and last knots each carry multiplicity `degree + 1`
/// (clamping the curve/surface to its end control points), and the
/// interior knots step uniformly `1, 2, …, n - degree - 1`. The
/// parameter domain is therefore `[0, n - degree]`, which is
/// non-degenerate whenever `n > degree` (the caller guarantees this by
/// sampling more points than the degree).
///
/// This is the inverse of the importer's `expand_knot_vector`: the
/// writer collapses this expanded vector back into `(distinct, mult)`
/// pairs, the importer re-expands it, and the two agree exactly.
fn clamped_uniform_knots(n: usize, degree: usize) -> Vec<f64> {
    // Guard: a valid clamped vector needs n > degree. If the sampler
    // produced too few points, fall back to the minimum legal grid by
    // clamping the interior span count to zero (Bézier-like), which
    // still yields a non-degenerate domain of length 1.
    let interior = n.saturating_sub(degree + 1);
    let span_max = (interior + 1) as f64; // domain end = n - degree
    let mut knots = Vec::with_capacity(n + degree + 1);
    for _ in 0..=degree {
        knots.push(0.0);
    }
    for i in 1..=interior {
        knots.push(i as f64);
    }
    for _ in 0..=degree {
        knots.push(span_max);
    }
    knots
}

/// Extract surface parameters into serializable SurfaceData
/// If `fillet`'s spine is a straight line, return `(origin, axis)` for the
/// exact cylinder it lies on (origin = spine start, a point on the axis; axis =
/// unit spine direction). Returns `None` for a curved spine (a canal surface,
/// not a cylinder). Straightness is decided geometrically — every interior
/// spine sample must lie on the chord through the endpoints — so it is
/// independent of which concrete `Curve` type backs the spine.
fn straight_fillet_cylinder_axis(fillet: &CylindricalFillet) -> Option<([f64; 3], [f64; 3])> {
    let p0 = fillet.spine.evaluate(0.0).ok()?.position;
    let p1 = fillet.spine.evaluate(1.0).ok()?.position;
    let ax = [p1.x - p0.x, p1.y - p0.y, p1.z - p0.z];
    let len = (ax[0] * ax[0] + ax[1] * ax[1] + ax[2] * ax[2]).sqrt();
    if len < 1e-9 {
        return None; // degenerate spine
    }
    let axis = [ax[0] / len, ax[1] / len, ax[2] / len];
    // Scale-relative straightness tolerance: interior samples' perpendicular
    // offset from the chord must vanish.
    let tol = 1e-6 * len.max(1.0);
    for k in 1..8 {
        let t = k as f64 / 8.0;
        let p = fillet.spine.evaluate(t).ok()?.position;
        let d = [p.x - p0.x, p.y - p0.y, p.z - p0.z];
        let along = d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2];
        let perp = [
            d[0] - axis[0] * along,
            d[1] - axis[1] * along,
            d[2] - axis[2] * along,
        ];
        let perp_mag = (perp[0] * perp[0] + perp[1] * perp[1] + perp[2] * perp[2]).sqrt();
        if perp_mag > tol {
            return None; // curved spine → canal surface, not a cylinder
        }
    }
    Some(([p0.x, p0.y, p0.z], axis))
}

/// If `ruled` is an EXACT translational sweep of a NURBS rail, return the
/// equivalent exact `SurfaceData::BSpline` / `SurfaceData::Nurbs`.
///
/// Preconditions verified (any failure → `None`, caller falls back to the
/// sampled grid):
///
/// 1. **Shared basis** — both rails' `to_nurbs()` forms agree in degree,
///    knot vector and weights (a ruled surface between rails with
///    different bases is not a tensor-product surface on either basis).
/// 2. **Knot domain [0, 1]** — `RuledSurface` feeds its `u ∈ [0, 1]`
///    RAW to the rails, and a STEP reader evaluates the written surface
///    on its knot domain; the two parameterisations coincide only when
///    the knot vector spans exactly [0, 1] (which the extrude path
///    guarantees: profile-edge NURBS and `subcurve` halves are
///    [0, 1]-normalised). Emitting a different domain would silently
///    invalidate every exported pcurve on the face.
/// 3. **Constant displacement** — every top CP is the matching bottom CP
///    plus one shared vector `d` (the extrusion sweep).
/// 4. **Parameterisation identity** — the rails evaluate identically to
///    their NURBS forms at sampled parameters. Exact (0-distance) for
///    true `NurbsCurve` rails; REJECTS rails whose `to_nurbs()`
///    re-parameterises (an `Arc`'s rational-Bézier form is angle-
///    nonlinear), because the written surface would disagree with the
///    live surface's (u, v) frame and distort every projected pcurve.
///
/// With 1–4 satisfied, `S(u,v) = (1−v)·C_b(u) + v·C_t(u)` equals the
/// degree-(p, 1) NURBS surface with rows `[P_b_i, P_b_i + d]` and per-row
/// duplicated weights: the v-linear combination happens in homogeneous
/// space with identical row weights, so the rational denominator is
/// v-independent and the surface is pointwise identical, not fitted.
fn exact_swept_ruled_surface(ruled: &RuledSurface) -> Option<SurfaceData> {
    let b = ruled.curve1.to_nurbs();
    let t = ruled.curve2.to_nurbs();

    // 1. Shared basis.
    if b.degree != t.degree
        || b.control_points.len() != t.control_points.len()
        || b.knots.len() != t.knots.len()
    {
        return None;
    }
    if !b
        .knots
        .iter()
        .zip(t.knots.iter())
        .all(|(x, y)| (x - y).abs() < 1e-12)
    {
        return None;
    }
    if !b
        .weights
        .iter()
        .zip(t.weights.iter())
        .all(|(x, y)| (x - y).abs() < 1e-12)
    {
        return None;
    }

    // 2. Knot domain [0, 1].
    let (first, last) = (b.knots.first()?, b.knots.last()?);
    if first.abs() > 1e-12 || (last - 1.0).abs() > 1e-12 {
        return None;
    }

    // 3. Constant displacement between the control nets.
    let p0b = b.control_points.first()?;
    let p0t = t.control_points.first()?;
    let d = *p0t - *p0b;
    let scale = b
        .control_points
        .iter()
        .chain(t.control_points.iter())
        .map(|p| p.x.abs().max(p.y.abs()).max(p.z.abs()))
        .fold(1.0_f64, f64::max);
    let tol = 1e-9 * scale;
    if !b
        .control_points
        .iter()
        .zip(t.control_points.iter())
        .all(|(pb, pt)| (*pt - (*pb + d)).magnitude() <= tol)
    {
        return None;
    }

    // 4. Parameterisation identity of each rail with its NURBS form.
    for u in [0.0, 0.17, 0.5, 0.83, 1.0] {
        let rb = ruled.curve1.point_at(u).ok()?;
        let nb = b.point_at(u).ok()?;
        if rb.distance(&nb) > tol {
            return None;
        }
        let rt = ruled.curve2.point_at(u).ok()?;
        let nt = t.point_at(u).ok()?;
        if rt.distance(&nt) > tol {
            return None;
        }
    }

    // Control net: rows in [u][v] order, v-degree 1 over knots
    // [0, 0, 1, 1] (domain [0, 1] — matches the ruled v exactly). The
    // top row uses the STORED top CPs (exact), not `pb + d`.
    let control_points: Vec<Vec<[f64; 3]>> = b
        .control_points
        .iter()
        .zip(t.control_points.iter())
        .map(|(pb, pt)| vec![[pb.x, pb.y, pb.z], [pt.x, pt.y, pt.z]])
        .collect();
    let knots_u = b.knots.clone();
    let knots_v = vec![0.0, 0.0, 1.0, 1.0];
    let degree_u = b.degree as u32;
    let degree_v = 1u32;

    let rational = b.weights.iter().any(|w| (w - 1.0).abs() > 1e-12);
    if rational {
        let weights: Vec<Vec<f64>> = b.weights.iter().map(|&w| vec![w, w]).collect();
        Some(SurfaceData::Nurbs {
            control_points,
            weights,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        })
    } else {
        Some(SurfaceData::BSpline {
            control_points,
            knots_u,
            knots_v,
            degree_u,
            degree_v,
        })
    }
}

/// Identify the kernel `Surface` implementor behind a trait object for
/// error/approximation-marker reporting. Tries every concrete type known
/// to fall through to the sampled fallback below (fillets whose blend
/// shape isn't one of the tightly-gated exact cases, and the G2 blending
/// family) before falling back to the `Debug` struct-name prefix, so a
/// future `Surface` implementor no one has enumerated here still gets a
/// usable (if less precise) name instead of a blank one.
fn surface_type_name(surface: &dyn Surface) -> String {
    let any = surface.as_any();
    if any.downcast_ref::<SphericalFillet>().is_some() {
        return "SphericalFillet".to_string();
    }
    if any.downcast_ref::<ToroidalFillet>().is_some() {
        return "ToroidalFillet".to_string();
    }
    if any.downcast_ref::<VariableRadiusFillet>().is_some() {
        return "VariableRadiusFillet".to_string();
    }
    if any.downcast_ref::<CylindricalFillet>().is_some() {
        return "CylindricalFillet (curved spine)".to_string();
    }
    if any.downcast_ref::<G2BlendingSurface>().is_some() {
        return "G2BlendingSurface".to_string();
    }
    if any.downcast_ref::<CubicG2Blend>().is_some() {
        return "CubicG2Blend".to_string();
    }
    if any.downcast_ref::<QuarticG2Blend>().is_some() {
        return "QuarticG2Blend".to_string();
    }
    if any.downcast_ref::<RuledSurface>().is_some() {
        return "RuledSurface (non-swept)".to_string();
    }
    // Unknown to this function: fall back to the leading identifier in
    // the Debug representation (every `#[derive(Debug)]` struct/tuple
    // starts with its type name before the first `{`/`(`).
    let debug = format!("{:?}", surface);
    debug
        .split(['{', '('])
        .next()
        .unwrap_or("<unknown surface type>")
        .trim()
        .to_string()
}

fn extract_surface_data(surface: &dyn Surface) -> Result<SurfaceData, ExportError> {
    let any = surface.as_any();

    if let Some(plane) = any.downcast_ref::<GeoPlane>() {
        return Ok(SurfaceData::Plane {
            origin: [plane.origin.x, plane.origin.y, plane.origin.z],
            normal: [plane.normal.x, plane.normal.y, plane.normal.z],
        });
    }

    let arr = |v: Vector3| [v.x, v.y, v.z];
    if let Some(cyl) = any.downcast_ref::<GeoCylinder>() {
        return Ok(SurfaceData::Cylinder {
            origin: [cyl.origin.x, cyl.origin.y, cyl.origin.z],
            axis: [cyl.axis.x, cyl.axis.y, cyl.axis.z],
            radius: cyl.radius,
            ref_dir: Some(arr(cyl.ref_dir)),
        });
    }

    // A fillet on a STRAIGHT edge (e.g. a box edge) is an exact circular
    // CYLINDER: the rolling ball of constant `radius` rolls along a straight
    // spine (the cylinder centre line), sweeping a quarter-band of a genuine
    // cylinder. The kernel keeps it as a distinct `CylindricalFillet` (its own
    // trim frame), which the analytic downcasts above miss — so without this
    // branch it fell to the degree-1 B-spline grid fallback below and STEP
    // emitted `B_SPLINE_SURFACE` instead of `CYLINDRICAL_SURFACE`. The band then
    // re-imported as a NURBS patch that tessellates OPEN (its sampled boundary
    // has no twin on the adjacent planar caps → T-junctions; #42). Emit the
    // exact `CYLINDRICAL_SURFACE` here, mirroring how a bore-rim `Torus` fillet
    // emits `TOROIDAL_SURFACE`; the quarter extent lives in the trim loop, not
    // the surface, exactly as ISO 10303-42 intends.
    //
    // TIGHTLY GATED to a straight spine: a fillet on a CURVED edge is a
    // canal/pipe surface, NOT a cylinder — it must keep falling through to the
    // sampled B-spline path, so it is not misdeclared as an infinite cylinder.
    if let Some(fillet) = any.downcast_ref::<CylindricalFillet>() {
        if let Some((origin, axis)) = straight_fillet_cylinder_axis(fillet) {
            // No kernel chart of its own as a cylinder: no pcurve is computed
            // in one (`pcurve` skips non-analytic carriers), so the writer's
            // derived frame is as good as any.
            return Ok(SurfaceData::Cylinder {
                origin,
                axis,
                radius: fillet.radius,
                ref_dir: None,
            });
        }
    }

    if let Some(sph) = any.downcast_ref::<GeoSphere>() {
        return Ok(SurfaceData::Sphere {
            center: [sph.center.x, sph.center.y, sph.center.z],
            radius: sph.radius,
            axis: Some(arr(sph.north_dir)),
            ref_dir: Some(arr(sph.ref_dir)),
        });
    }

    if let Some(cone) = any.downcast_ref::<GeoCone>() {
        return Ok(SurfaceData::Cone {
            apex: [cone.apex.x, cone.apex.y, cone.apex.z],
            axis: [cone.axis.x, cone.axis.y, cone.axis.z],
            half_angle: cone.half_angle,
            ref_dir: Some(arr(cone.ref_dir)),
        });
    }

    if let Some(torus) = any.downcast_ref::<GeoTorus>() {
        return Ok(SurfaceData::Torus {
            center: [torus.center.x, torus.center.y, torus.center.z],
            axis: [torus.axis.x, torus.axis.y, torus.axis.z],
            major_radius: torus.major_radius,
            minor_radius: torus.minor_radius,
            ref_dir: Some(arr(torus.ref_dir)),
        });
    }

    if let Some(nurbs_surf) = any.downcast_ref::<GeneralNurbsSurface>() {
        let cps: Vec<Vec<[f64; 3]>> = nurbs_surf
            .nurbs
            .control_points
            .iter()
            .map(|row| row.iter().map(|p| [p.x, p.y, p.z]).collect())
            .collect();
        let weights: Vec<Vec<f64>> = nurbs_surf.nurbs.weights.clone();
        let all_unit = weights
            .iter()
            .all(|row| row.iter().all(|&w| (w - 1.0).abs() < 1e-12));

        if all_unit {
            return Ok(SurfaceData::BSpline {
                control_points: cps,
                knots_u: nurbs_surf.nurbs.knots_u.values().to_vec(),
                knots_v: nurbs_surf.nurbs.knots_v.values().to_vec(),
                degree_u: nurbs_surf.nurbs.degree_u as u32,
                degree_v: nurbs_surf.nurbs.degree_v as u32,
            });
        }
        return Ok(SurfaceData::Nurbs {
            control_points: cps,
            weights,
            knots_u: nurbs_surf.nurbs.knots_u.values().to_vec(),
            knots_v: nurbs_surf.nurbs.knots_v.values().to_vec(),
            degree_u: nurbs_surf.nurbs.degree_u as u32,
            degree_v: nurbs_surf.nurbs.degree_v as u32,
        });
    }

    // A thread's flank is no spline and STEP has no entity for it: a spline
    // surface nearer to it everywhere (`SPLINE_ERROR`, 1e-8 mm) than the
    // uncertainty the file states, as an edge no spline holds exactly is
    // written.
    if let Some(h) = any.downcast_ref::<Helicoid>() {
        let (inner, outer) = h.spline().map_err(|e| ExportError::ExportFailed {
            reason: format!("a thread's flank: {e}"),
        })?;
        let knots_u = inner.knots.clone();
        return Ok(SurfaceData::BSpline {
            degree_u: inner.degree as u32,
            degree_v: 1,
            control_points: inner
                .control_points
                .iter()
                .zip(&outer.control_points)
                .map(|(p, q)| vec![[p.x, p.y, p.z], [q.x, q.y, q.z]])
                .collect(),
            knots_u,
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
        });
    }

    // An EXACTLY-SWEPT ruled lateral (SKETCH-DCM #45 follow-ups C item 2):
    // both rails share one NURBS basis (same degree / knots / weights) and
    // the top rail is the bottom rail translated by a constant vector —
    // the extrude walls of NURBS/ellipse/oblique-spline profiles. Such a
    // surface IS a NURBS surface: control net = rail CPs swept along the
    // displacement (v-degree 1), weights preserved per row. Emitting it
    // exactly maps the wall to a proper `B_SPLINE_SURFACE_WITH_KNOTS`
    // (rational complex form for rational rails) instead of the degree-1
    // sampled grid below. Non-swept / re-parameterised ruled surfaces
    // fall through to the sampled fallback unchanged.
    if let Some(ruled) = any.downcast_ref::<RuledSurface>() {
        if let Some(exact) = exact_swept_ruled_surface(ruled) {
            return Ok(exact);
        }
    }

    if let Some(sor) = any.downcast_ref::<GeoSurfaceOfRevolution>() {
        // Exact: a profile curve revolved about an axis → STEP SURFACE_OF_REVOLUTION.
        // The profile reuses the analytic curve paths (Line/Circle/Arc/NURBS), so a
        // revolved nozzle/vessel exports smooth instead of the degree-1 grid below
        // (the FreeCAD faceted-nozzle bug).
        return Ok(SurfaceData::SurfaceOfRevolution {
            axis_origin: [sor.axis_origin.x, sor.axis_origin.y, sor.axis_origin.z],
            axis_direction: [
                sor.axis_direction.x,
                sor.axis_direction.y,
                sor.axis_direction.z,
            ],
            profile: extract_curve_data(&*sor.profile_curve),
            angle: sor.angle,
        });
    }

    // Fallback: sample the surface on a grid and store as a degree-1
    // approximation, TAGGED as such (`SurfaceData::Approximated`, not
    // `BSpline` — a bare `BSpline` claims an authored exact control net,
    // which this sampled grid is not; see the H7 defect report). As with
    // the curve fallback, the knot vectors MUST be valid clamped vectors
    // sized to the control-point grid (`n + degree + 1` per direction),
    // NOT empty — an empty knot vector serializes to
    // `B_SPLINE_SURFACE_WITH_KNOTS(…,(),(),(),())`, which the importer
    // rejects ("knot vector is empty"), dropping the face and tearing
    // topology gaps in every adjacent edge. This was the root cause of
    // Roshera-exported solids failing to re-import as watertight:
    // boolean-split faces whose surface type the analytic downcasts
    // above didn't recognise fell here and lost their knots — so this
    // sampled path is a load-bearing part of the main export flow for
    // filleted/blended/boolean-split geometry and MUST keep producing
    // usable geometry; it must simply stop claiming to be exact.
    //
    // A `point_at` failure at any sampled (u, v) is refused with a typed
    // error rather than fabricated as `[0, 0, 0]` — a silent fabricated
    // coordinate is strictly worse than a failed export, and the caller
    // can act on a named, located failure.
    let source_type = surface_type_name(surface);
    let n = 10;
    let ((u_min, u_max), (v_min, v_max)) = surface.parameter_bounds();
    let mut cps: Vec<Vec<[f64; 3]>> = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let u = u_min + (u_max - u_min) * i as f64 / n as f64;
        let mut row = Vec::with_capacity(n + 1);
        for j in 0..=n {
            let v = v_min + (v_max - v_min) * j as f64 / n as f64;
            let pt = surface
                .point_at(u, v)
                .map_err(|e| ExportError::ExportFailed {
                    reason: format!(
                        "surface sampling failed for {} at (u={:.6}, v={:.6}): {}",
                        source_type, u, v, e
                    ),
                })?;
            row.push([pt.x, pt.y, pt.z]);
        }
        cps.push(row);
    }
    let (degree_u, degree_v) = (1usize, 1usize);
    let knots_u = clamped_uniform_knots(cps.len(), degree_u);
    let knots_v = clamped_uniform_knots(cps.first().map(|r| r.len()).unwrap_or(0), degree_v);
    Ok(SurfaceData::Approximated {
        source_type,
        control_points: cps,
        knots_u,
        knots_v,
        degree_u: degree_u as u32,
        degree_v: degree_v as u32,
    })
}

#[cfg(test)]
mod knot_tests {
    use super::clamped_uniform_knots;

    /// The clamped vector has the schema-mandated length `n + degree + 1`,
    /// clamps both ends to multiplicity `degree + 1`, and spans a
    /// non-degenerate, strictly-increasing interior — so the kernel's
    /// `KnotVector::validate(degree, n)` accepts it (the inverse of the
    /// "knot vector is empty" import failure this fixes).
    #[test]
    fn clamped_uniform_knots_are_valid_for_degree_one() {
        use geometry_engine::math::bspline::KnotVector;
        for n in 2..=20usize {
            let degree = 1usize;
            let k = clamped_uniform_knots(n, degree);
            assert_eq!(k.len(), n + degree + 1, "knot count n={n}");
            // Clamped ends.
            assert_eq!(k[0], k[degree], "start clamp n={n}");
            let last = k.len() - 1;
            assert_eq!(k[last], k[last - degree], "end clamp n={n}");
            // Non-decreasing.
            assert!(k.windows(2).all(|w| w[1] >= w[0]), "monotone n={n}");
            // Non-degenerate domain.
            assert!(k[last] > k[0], "domain non-degenerate n={n}");
            // The kernel accepts it.
            let kv = KnotVector::new(k).expect("knot vector constructs");
            kv.validate(degree, n)
                .unwrap_or_else(|e| panic!("kernel rejected clamped knots n={n}: {e:?}"));
        }
    }

    #[test]
    fn clamped_uniform_knots_never_empty() {
        // Even a degenerate-small grid must not produce an empty vector
        // (that was the exact serialization that broke re-import).
        for n in 2..=4usize {
            assert!(!clamped_uniform_knots(n, 1).is_empty());
        }
    }
}

#[cfg(test)]
mod surface_of_revolution_export_tests {
    use super::{extract_surface_data, CurveData, SurfaceData};
    use geometry_engine::math::{Point3, Vector3};
    use geometry_engine::primitives::curve::Line as GeoLine;
    use geometry_engine::primitives::surface::SurfaceOfRevolution as SoR;

    use super::{build_curve_from_data, extract_curve_data, Curve, GeoArc, GeoCircle};

    /// A file written before the start, the range and the interior point were
    /// kept still reads.
    #[test]
    fn data_without_the_newer_fields_reads() {
        let circle = r#"{"Circle":{"center":[0,0,1],"normal":[0,0,1],"radius":2}}"#;
        let circle: CurveData = serde_json::from_str(circle).unwrap();
        let p = build_curve_from_data(&circle)
            .unwrap()
            .point_at(0.0)
            .unwrap();
        assert!(p.distance(&Point3::new(2.0, 0.0, 1.0)) < 1e-12, "{p:?}");
        let id = uuid::Uuid::nil();
        let edge = format!(
            r#"{{"start_vertex":"{id}","end_vertex":"{id}","curve":null,"orientation":true}}"#
        );
        let edge: super::EdgeData = serde_json::from_str(&edge).unwrap();
        assert_eq!(edge.range, None);
        let face = r#"{"surface":null,"outer_loop":null,"inner_loops":[],"orientation":true}"#;
        let face: super::FaceData = serde_json::from_str(face).unwrap();
        assert_eq!(face.interior, None);
    }

    /// The kernel holds a parameter between the ends of its range, which stops
    /// the program where the last comes first.
    #[test]
    fn an_ellipse_whose_range_runs_back_is_none() {
        let read = |range: &str| {
            let e = format!(
                r#"{{"Ellipse":{{"center":[0,0,1],"normal":[0,0,1],"major_dir":[1,0,0],"major":2,"minor":1,"range":{range}}}}}"#
            );
            build_curve_from_data(&serde_json::from_str(&e).unwrap())
        };
        assert!(read("[0.5,2.5]").is_some());
        assert!(read("[2.5,0.5]").is_none());
    }

    /// An arc that runs against its normal, one measured from a direction of
    /// its own (as any moved arc is), and a circle that starts elsewhere than
    /// the kernel would start it come back point for point.
    #[test]
    fn arcs_and_circles_come_back_as_they_run() {
        let c = Point3::new(1.0, -2.0, 0.5);
        let n = Vector3::new(0.3, -0.7, 0.5);
        let from = n.cross(&Vector3::new(0.2, 0.9, 0.4));
        let start = c + from.normalize().unwrap() * 2.5;
        let curves: Vec<Box<dyn Curve>> = vec![
            Box::new(GeoArc::new(c, n, 2.5, 0.4, 1.3).unwrap()),
            Box::new(GeoArc::new(c, n, 2.5, 0.4, -1.3).unwrap()),
            Box::new(GeoArc::new(c, Vector3::Z, 2.5, 1.0, -4.0).unwrap()),
            Box::new(GeoArc::with_x_axis(c, n, from, 2.5, 0.4, 1.3).unwrap()),
            Box::new(GeoCircle::new_starting_at(c, n, 2.5, start).unwrap()),
        ];
        for (k, had) in curves.iter().enumerate() {
            let got = build_curve_from_data(&extract_curve_data(had.as_ref())).unwrap();
            for t in [0.0, 0.2, 0.7, 1.0] {
                let (p, q) = (had.point_at(t).unwrap(), got.point_at(t).unwrap());
                assert!(p.distance(&q) < 1e-13, "curve {k} at {t}: {p:?} {q:?}");
            }
        }
    }

    /// A SurfaceOfRevolution must export as an EXACT analytic surface, not the
    /// degree-1 grid fallback that faceted revolved parts in FreeCAD. The extract
    /// path must keep it analytic and preserve the profile curve exactly.
    #[test]
    fn surface_of_revolution_extracts_analytic_not_faceted() {
        // A vertical line at radius 5, revolved 2π about Z (a cylinder as a SoR).
        let profile = Box::new(GeoLine::new(
            Point3::new(5.0, 0.0, 0.0),
            Point3::new(5.0, 0.0, 10.0),
        ));
        let sor = SoR::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
            profile,
            std::f64::consts::TAU,
        )
        .expect("surface of revolution constructs");

        match extract_surface_data(&sor).expect("a well-formed SurfaceOfRevolution samples fine") {
            SurfaceData::SurfaceOfRevolution {
                angle,
                profile,
                axis_direction,
                ..
            } => {
                assert!(
                    (angle - std::f64::consts::TAU).abs() < 1e-9,
                    "full-revolution angle preserved"
                );
                assert!(
                    matches!(profile, CurveData::Line { .. }),
                    "profile stays an exact Line, not a faceted polyline"
                );
                assert!((axis_direction[2] - 1.0).abs() < 1e-9, "axis is +Z");
            }
            other => panic!("SurfaceOfRevolution faceted to the fallback: {other:?}"),
        }
    }
}

#[cfg(test)]
mod multi_body_snapshot_tests {
    //! A multi-body boolean result must reach the `.ros` snapshot as several
    //! LUMPS, not as a body with cavities.

    use super::BRepSnapshot;
    use geometry_engine::math::{Matrix4, Vector3};
    use geometry_engine::operations::{
        boolean_operation, transform_solid, BooleanOp, BooleanOptions, TransformOptions,
    };
    use geometry_engine::primitives::topology_builder::{BRepModel, GeometryId, TopologyBuilder};

    /// Union of two 10³ boxes 30mm apart — the canonical multi-body case.
    ///
    /// `SolidData.shells` is read downstream (the STEP writer, notably) as
    /// "outer, then VOIDS", so a peer body landing there is exported as a
    /// hollow. This pins that the snapshot separates them: `shells` carries the
    /// outer boundary alone and the sibling body travels in `peer_shells`.
    #[test]
    fn disjoint_union_snapshots_its_peer_body_outside_the_void_list() {
        let mut model = BRepModel::new();
        let mk = |model: &mut BRepModel| match TopologyBuilder::new(model)
            .create_box_3d(10.0, 10.0, 10.0)
        {
            Ok(GeometryId::Solid(id)) => id,
            other => panic!("expected a solid; got {other:?}"),
        };
        let a = mk(&mut model);
        let b = mk(&mut model);
        transform_solid(
            &mut model,
            b,
            Matrix4::from_translation(&Vector3::new(30.0, 0.0, 0.0)),
            TransformOptions::default(),
        )
        .expect("translating a valid box must succeed");
        let united = boolean_operation(
            &mut model,
            a,
            b,
            BooleanOp::Union,
            BooleanOptions::default(),
        )
        .expect("union of two disjoint boxes must not fail");

        let snapshot = BRepSnapshot::from_model(&model).expect("snapshot a two-body model");
        let (_, solid) = snapshot
            .solids
            .iter()
            .find(|(_, s)| !s.peer_shells.is_empty())
            .unwrap_or_else(|| {
                panic!(
                    "solid {united} is two disjoint bodies — the snapshot must \
                     carry its peer, or the `.ros` file loses a lump"
                )
            });
        assert_eq!(
            solid.peer_shells.len(),
            1,
            "one sibling body beyond the outer shell",
        );
        assert_eq!(
            solid.shells.len(),
            1,
            "`shells` is outer + VOIDS; a disjoint sibling body must not appear \
             there, or it exports as a cavity",
        );
    }
}

#[cfg(test)]
mod fallback_refusal_tests {
    // H7: the sampled-grid fallback must not silently masquerade an
    // unsupported surface as an authored exact `BSpline`, and must not
    // fabricate `[0, 0, 0]` when a sampled point genuinely fails.
    use super::{extract_surface_data, BRepSnapshot, SurfaceData};
    use geometry_engine::math::Point3;
    use geometry_engine::primitives::fillet_surfaces::SphericalFillet;
    use geometry_engine::primitives::topology_builder::BRepModel;

    /// `SphericalFillet` is a real, production-reachable `Surface`
    /// implementor (minted by `operations/fillet.rs` for vertex blends)
    /// that has NO analytic downcast in `extract_surface_data` — it used
    /// to fall to the sampled grid and come back as a bare
    /// `SurfaceData::BSpline`, indistinguishable from an authored exact
    /// control net. It must now come back tagged as an approximation,
    /// naming the surface type it approximates.
    #[test]
    fn spherical_fillet_extracts_as_a_tagged_approximation_not_bare_bspline() {
        let fillet = SphericalFillet::new(Point3::new(0.0, 0.0, 0.0), 1.0, Vec::new())
            .expect("spherical fillet constructs with no adjacent edges (default octant bounds)");

        match extract_surface_data(&fillet).expect("a well-formed fillet samples fine") {
            SurfaceData::Approximated { source_type, .. } => {
                assert_eq!(source_type, "SphericalFillet");
            }
            other => panic!(
                "SphericalFillet exported as {other:?} — indistinguishable from authored \
                 exact geometry"
            ),
        }
    }

    /// A `point_at` failure while sampling the fallback grid must refuse
    /// with a typed, located error — not silently write `[0, 0, 0]` as a
    /// fabricated coordinate. Forcing `radius = 0.0` post-construction
    /// (the field is `pub`) makes every sampled point coincide with the
    /// fillet's center, so the surface's own normal computation divides
    /// by zero at every (u, v).
    #[test]
    fn point_at_failure_refuses_instead_of_fabricating_origin() {
        let mut fillet = SphericalFillet::new(Point3::new(1.0, 2.0, 3.0), 1.0, Vec::new())
            .expect("spherical fillet constructs");
        fillet.radius = 0.0;

        let err = extract_surface_data(&fillet)
            .expect_err("a degenerate surface must refuse, not fabricate [0, 0, 0] points");
        let msg = err.to_string();
        assert!(
            msg.contains("SphericalFillet"),
            "error should name the offending surface type: {msg}"
        );
    }

    /// KNOWN SCOPE BOUNDARY — documented, not silently glossed over.
    ///
    /// The `Approximated` marker survives ordinary `BRepSnapshot`
    /// (de)serialization (msgpack on disk, or any direct
    /// serialize/deserialize of the snapshot) perfectly: it is just
    /// another serde variant, so a .ros GEOM chunk that stored it reads
    /// it back unchanged. It does NOT survive a full model-level
    /// round-trip — `to_model()` into a live kernel `BRepModel`, then
    /// `from_model()` again — because:
    ///
    /// 1. The kernel's `Surface` trait has no "this is a sampled
    ///    approximation" bit, and `geometry-engine` is out of scope for
    ///    this fix (per the task brief: "never touch geometry-engine
    ///    source"). `to_model()` can only reconstruct the sampled grid
    ///    as a bona fide `GeneralNurbsSurface` — structurally identical
    ///    to an authored one.
    /// 2. The production import path that actually exercises this
    ///    (`ros.rs::RosImport::into_model`, via the api-server import
    ///    route) materialises a bare `BRepModel` from the snapshot,
    ///    discarding `BRepSnapshot::metadata` entirely — so even a
    ///    metadata-side-channel (e.g. recording approximated surface
    ///    UUIDs in `BRepMetadata.properties`) would need that method's
    ///    return type changed and its callers updated to carry it
    ///    through. (The route DOES now report HIST/PROV counts from
    ///    `RosImport`; snapshot metadata is a separate, still-dropped
    ///    channel.)
    ///
    /// Closing this fully needs a kernel-level provenance field, or
    /// threading snapshot metadata through the live-model lifecycle
    /// (session storage, timeline) end to end — both out of scope here.
    /// This test PINS the current, documented behavior (the marker is
    /// single-hop) so a future fix has a red to turn green instead of an
    /// undiscovered gap; if this now preserves `Approximated`, update or
    /// remove this test and the comment above it.
    #[test]
    fn approximated_marker_is_single_hop_a_bare_model_round_trip_launders_it() {
        let mut model = BRepModel::new();
        let fillet = SphericalFillet::new(Point3::new(0.0, 0.0, 0.0), 1.0, Vec::new())
            .expect("spherical fillet constructs");
        model.surfaces.add(Box::new(fillet));

        let snapshot1 = BRepSnapshot::from_model(&model).expect("first export succeeds");
        assert!(
            matches!(snapshot1.surfaces[0].1, SurfaceData::Approximated { .. }),
            "sanity: first export should be tagged Approximated"
        );

        let model2 = snapshot1
            .to_model(crate::formats::Reading::NOW)
            .expect("the model the snapshot holds");
        let snapshot2 = BRepSnapshot::from_model(&model2).expect("second export succeeds");

        match &snapshot2.surfaces[0].1 {
            SurfaceData::BSpline { .. } => {
                // Documented current behavior — see the doc comment above.
            }
            other => panic!(
                "expected the documented laundering behavior (a bare BSpline) — got \
                 {other:?} instead. If the marker now survives, the scope-boundary \
                 comment above is stale and should be updated."
            ),
        }
    }
}
