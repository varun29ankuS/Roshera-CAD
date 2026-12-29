//! Dimensions ADDED to a sheet by an agent or a person: they choose WHAT to
//! dimension and WHERE; the kernel measures every number from the B-Rep.
//!
//! The automatic sheet is derived from the model's dimension table. What is
//! added on top of it is recorded here, as an [`AddedDimension`]: the view it
//! is drawn in and WHAT it measures ([`AddedSpec`]) -- the features of the
//! part, each named by the persistent ids of its faces ([`Feature`]), never by
//! a coordinate and never by a value. No request carries a number for a
//! measured dimension.
//!
//! * a **linear** dimension between two features -- a plane, a feature axis
//!   (cylinder, cone, torus or sphere), a cylinder's tangent line, a straight
//!   or circular edge, a vertex, or a rim (the circle where two coaxial turned
//!   faces meet, as [`super::station_graph`] reads it) -- along a principal
//!   axis, along the view's horizontal or vertical, or aligned;
//! * a **diameter**, **radius**, **angle** (between two planes or two straight
//!   edges), a cone's **angle**, an **arc length**;
//! * a **callout** the kernel already recognises: a hole stack, a hole
//!   pattern, a pitch circle, a chamfer ([`CalloutKind`]); a thread is refused,
//!   the kernel recognises none;
//! * a **group** of linear dimensions from one datum feature -- baseline,
//!   chain or ordinate ([`GroupStyle`]).
//!
//! A request that does not define a measurement is refused with a typed
//! reason ([`DimensionRefusal`]): two planes that are not parallel for a
//! linear distance, a face that is not a cylinder for a diameter, a direction
//! that is not in the view's plane (it would be drawn short of its value).
//!
//! ## Persistence
//!
//! The records live on the sheet ([`Drawing::added_dimensions`]) keyed by a
//! durable key minted from the view and the spec. A sheet is rebuilt from the
//! model every time (a model change, an undo, a restart); after the history is
//! replayed, [`materialize_added_dimensions`] resolves every record's faces by
//! their persistent ids on the LIVE model, measures it again and puts it on
//! its view as an ordinary [`Dimension2d`] (id and key from the record). A
//! record whose face is gone is not drawn: the sheet certificate reports it
//! `dangling` ([`super::sheet_certificate`]), it is never moved to another
//! face.
//!
//! ## Certified like every other dimension
//!
//! The certificate re-measures an added dimension from its record on the live
//! model ([`live_check`]): consistent, stale (the part moved: both numbers),
//! or dangling (a face is gone). The station graph reads an added linear
//! dimension like any other (kind `length`, its faces, its direction, its ends
//! on the stations it measures).

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::dimension_edit::{DimStyle, DimensionEdit};
use super::dimensioning::Dimension2d;
use super::hands::{KeyedDimensionEdit, LayoutEdit};
use super::projection::project_point;
use super::types::{Drawing, ProjectionType, ViewSource};
use crate::math::Point3;
use crate::primitives::persistent_id::PersistentId;
use crate::primitives::solid::SolidId;
use crate::primitives::topology_builder::BRepModel;
use crate::readable::adjacency::{
    attributed_adjacency_graph, rim_circle, AdjacencyCacheScope, AttributedAdjacencyGraph,
    FaceGeometry,
};
use crate::readable::DimensionRecord;

/// Namespace of the keys minted for added dimensions and groups.
const ADDED_KEY_NS: Uuid = Uuid::from_u128(0x6164_6465_6400_4000_8000_6469_6d61_6464);

/// A plane is square to a direction when `|n . d| >= 1 - PLANE_SQUARE` (the
/// station graph's own threshold, so it sees the same stations).
const PLANE_SQUARE: f64 = 1e-9;
/// A line or axis lies square to (or along) a direction within this.
const AXIS_SQUARE: f64 = 1e-6;
/// A direction lies in a view's plane when `|v . d|` is below this: the view
/// draws it at its true length.
const IN_PLANE: f64 = 1e-6;
/// Samples per edge read for its shape.
const EDGE_SAMPLES: usize = 12;

// ── Refusals ────────────────────────────────────────────────────────────────

/// A request refused: a stable code (`reason`) and a sentence saying why and
/// what to name instead. Nothing is changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DimensionRefusal {
    pub reason: &'static str,
    pub message: String,
}

impl std::fmt::Display for DimensionRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.reason)
    }
}

pub(super) fn refuse(reason: &'static str, message: impl Into<String>) -> DimensionRefusal {
    DimensionRefusal {
        reason,
        message: message.into(),
    }
}

/// Is this refusal the face (or the part) being GONE, rather than a feature
/// that no longer has the shape the dimension measures?
pub fn is_gone(r: &DimensionRefusal) -> bool {
    matches!(r.reason, "gone" | "part_gone" | "no_such_view")
}

// ── What is named ───────────────────────────────────────────────────────────

/// Which of a cylinder's two tangent lines: the one at the smaller or the
/// larger coordinate along the measured direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Min,
    Max,
}

/// A feature of the part as a request names it: by its LIVE face, edge or
/// vertex id (what the agent reads off the sheet and the part).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeaturePick {
    /// A planar face.
    Plane { face: u32 },
    /// The axis of a cylinder, cone or torus face (a sphere's centre).
    Axis { face: u32 },
    /// One of a cylinder face's two tangent lines.
    Tangent { face: u32, side: Side },
    /// A straight or circular edge: its id, or its two faces.
    Edge {
        #[serde(default)]
        edge: Option<u32>,
        #[serde(default)]
        faces: Option<[u32; 2]>,
    },
    /// A vertex: its id, or the faces that meet at it.
    Vertex {
        #[serde(default)]
        vertex: Option<u32>,
        #[serde(default)]
        faces: Option<Vec<u32>>,
    },
    /// The circle where two coaxial turned faces meet.
    Rim { faces: [u32; 2] },
}

/// A feature as it is RECORDED: by the persistent ids of its faces (hex), so
/// a rebuilt sheet names the same feature and a feature whose face is gone
/// is reported, never moved. An edge is its two faces and, when it was
/// picked by its id, that edge's own persistent id: two faces can meet in
/// more than one edge (a shaft's cap and side either side of a lug), and the
/// dimension measures the one picked. A vertex is the faces that meet at it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Feature {
    Plane {
        face: String,
    },
    Axis {
        face: String,
    },
    Tangent {
        face: String,
        side: Side,
    },
    Edge {
        faces: [String; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edge: Option<String>,
    },
    Vertex {
        faces: Vec<String>,
    },
    Rim {
        faces: [String; 2],
    },
}

/// Which of the two supplementary angles two features make is meant, when
/// they do not meet at a corner that decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AngleOpening {
    /// The smaller (90° or less).
    Acute,
    /// The larger (90° or more).
    Obtuse,
}

impl AngleOpening {
    /// The one of `theta` and its supplement this opening names.
    fn pick(self, theta: f64) -> f64 {
        let other = std::f64::consts::PI - theta;
        match self {
            AngleOpening::Acute => theta.min(other),
            AngleOpening::Obtuse => theta.max(other),
        }
    }
}

/// The direction a linear dimension measures along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Along {
    X,
    Y,
    Z,
    /// The model axis the view draws horizontally.
    Horizontal,
    /// The model axis the view draws vertically.
    Vertical,
    /// The direction the two features define: a plane's normal, the line
    /// between two points, the perpendicular between a point and an axis or
    /// between two parallel axes.
    Aligned,
}

/// A callout the kernel recognises on the part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalloutKind {
    /// A hole stack: drill, depth, counterbore / countersink.
    Hole,
    /// A pattern of identical holes ("4× Ø6.6 THRU").
    Pattern,
    /// A pitch circle of a bolt circle.
    Pcd,
    /// A chamfer ("1 × 45°").
    Chamfer,
    /// A thread: refused, the kernel recognises none.
    Thread,
}

/// How a group of linear dimensions from one datum is stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupStyle {
    /// Every feature from the datum.
    Baseline,
    /// Each feature from the one before it, the first from the datum.
    Chain,
    /// Every feature from the datum, written as ordinate values.
    Ordinate,
}

/// What an added dimension measures, as recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AddedSpec {
    Linear {
        from: Feature,
        to: Feature,
        along: Along,
    },
    Diameter {
        face: String,
    },
    Radius {
        face: String,
    },
    Angle {
        from: Feature,
        to: Feature,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opening: Option<AngleOpening>,
    },
    ConeAngle {
        face: String,
    },
    ArcLength {
        edge: Feature,
    },
    Callout {
        callout: CalloutKind,
        face: String,
    },
}

impl AddedSpec {
    /// The kind's name, as a reattach compares it.
    pub fn kind_name(&self) -> &'static str {
        match self {
            AddedSpec::Linear { .. } => "linear",
            AddedSpec::Diameter { .. } => "diameter",
            AddedSpec::Radius { .. } => "radius",
            AddedSpec::Angle { .. } => "angle",
            AddedSpec::ConeAngle { .. } => "cone_angle",
            AddedSpec::ArcLength { .. } => "arc_length",
            AddedSpec::Callout { .. } => "callout",
        }
    }
}

/// What a request asks to add, naming LIVE ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DimensionRequest {
    Linear {
        from: FeaturePick,
        to: FeaturePick,
        along: Along,
    },
    Diameter {
        face: u32,
    },
    Radius {
        face: u32,
    },
    /// Between two planes or two straight edges. Two faces that meet make
    /// the wedge at their common edge; two edges that meet at a corner make
    /// the corner's angle. Otherwise they make two supplementary angles and
    /// `opening` names which (else the request is refused).
    Angle {
        from: FeaturePick,
        to: FeaturePick,
        #[serde(default)]
        opening: Option<AngleOpening>,
    },
    ConeAngle {
        face: u32,
    },
    ArcLength {
        edge: FeaturePick,
    },
    Callout {
        callout: CalloutKind,
        face: u32,
    },
}

/// One member of a group: its group's key, the style and its place in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMember {
    pub group: String,
    pub style: GroupStyle,
    pub order: usize,
}

/// One added dimension, as the sheet records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedDimension {
    /// Its id on the sheet (`data-dim-id`), stable across rebuilds.
    pub id: String,
    /// The view it is drawn in: the view's stable id (which a rename and a
    /// rebuild keep), never its name.
    pub view: String,
    pub spec: AddedSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupMember>,
    /// Who added it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
}

/// Every added dimension on a sheet, by key.
pub type AddedDimensions = BTreeMap<String, AddedDimension>;

/// An added dimension as one layout edit records it: `None` deletes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyedAddedDimension {
    pub key: String,
    #[serde(default)]
    pub dimension: Option<AddedDimension>,
}

/// The durable key of an added dimension: minted from its view and spec
/// (and, when that key is held, a counter).
fn added_key(view: &str, spec: &AddedSpec, salt: u32) -> String {
    let mut buf = view.to_uppercase().into_bytes();
    buf.push(0);
    buf.extend(serde_json::to_vec(spec).unwrap_or_default());
    if salt > 0 {
        buf.push(0);
        buf.extend(salt.to_le_bytes());
    }
    Uuid::new_v5(&ADDED_KEY_NS, &buf).hyphenated().to_string()
}

/// The key a new record takes. A record keeps its key for life (what was
/// authored on it is stored by it), so after a reattach or a group restyle
/// the key minted from a spec may be held by a record that now measures
/// something else: the next key of the same mint is taken. Never two records
/// under one key; the same state always mints the same key.
fn free_key(drawing: &Drawing, view: &str, spec: &AddedSpec, taken: &BTreeSet<String>) -> String {
    let mut salt = 0u32;
    loop {
        let key = added_key(view, spec, salt);
        if !drawing.added_dimensions.contains_key(&key)
            && !drawing.dimension_edits.contains_key(&key)
            && !taken.contains(&key)
        {
            return key;
        }
        salt += 1;
    }
}

/// The record of view `view` that already measures `spec` (other than the
/// one keyed `except`), with its key: a dimension is added once, whatever
/// its key -- a suppressed one too (it is restored, not added again).
fn measuring<'d>(
    drawing: &'d Drawing,
    view: &str,
    spec: &AddedSpec,
    except: Option<&str>,
) -> Option<(&'d str, &'d AddedDimension)> {
    drawing
        .added_dimensions
        .iter()
        .find(|(k, a)| {
            Some(k.as_str()) != except && a.view == view && same_measurement(&a.spec, spec)
        })
        .map(|(k, a)| (k.as_str(), a))
}

pub(super) fn pid_hex(pid: PersistentId) -> String {
    format!("{:032x}", pid.as_u128())
}

pub(super) fn parse_pid(hex: &str) -> Option<PersistentId> {
    u128::from_str_radix(hex.trim(), 16).ok().map(PersistentId)
}

// ── Vector helpers ─────────────────────────────────────────────────────────

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> Option<V3> {
    let n = norm(a);
    (n > 1e-12).then(|| scale(a, 1.0 / n))
}
/// `v` with its first significant component positive: one sign per axis, so
/// a direction and its opposite are recorded and drawn alike.
fn canonical(v: V3) -> V3 {
    match v.iter().find(|c| c.abs() > 1e-9) {
        Some(c) if *c < 0.0 => scale(v, -1.0),
        _ => v,
    }
}
fn p3(v: V3) -> Point3 {
    Point3::new(v[0], v[1], v[2])
}
/// The part of `v` square to the unit `k`.
fn reject(v: V3, k: V3) -> V3 {
    sub(v, scale(k, dot(v, k)))
}

// ── The view ───────────────────────────────────────────────────────────────

/// How a view draws model space: the model directions its horizontal and
/// vertical draw (`r0`, `r1`) and the direction it looks along (`v`).
#[derive(Debug, Clone, Copy)]
struct ViewBasis {
    r0: V3,
    r1: V3,
    v: V3,
}

fn view_basis(projection: ProjectionType) -> ViewBasis {
    let o = project_point(projection, Point3::new(0.0, 0.0, 0.0));
    let mut r0 = [0.0; 3];
    let mut r1 = [0.0; 3];
    for k in 0..3 {
        let mut e = [0.0; 3];
        e[k] = 1.0;
        let p = project_point(projection, p3(e));
        r0[k] = p[0] - o[0];
        r1[k] = p[1] - o[1];
    }
    let v = unit(cross(r0, r1)).unwrap_or([0.0, 0.0, 1.0]);
    ViewBasis { r0, r1, v }
}

impl ViewBasis {
    /// Does the view draw the unit direction `d` at its true length?
    fn shows_true(&self, d: V3) -> bool {
        let len = dot(self.r0, d).hypot(dot(self.r1, d));
        (len - 1.0).abs() <= IN_PLANE && dot(self.v, d).abs() <= IN_PLANE
    }

    /// A unit direction square to `k` that the view draws at true length,
    /// pointing up (or right) on the paper.
    fn across(&self, k: V3) -> V3 {
        let w = unit(cross(k, self.v))
            .or_else(|| unit(reject(self.r0, k)))
            .unwrap_or([1.0, 0.0, 0.0]);
        if dot(w, self.r1) < -1e-12 || (dot(w, self.r1).abs() <= 1e-12 && dot(w, self.r0) < 0.0) {
            scale(w, -1.0)
        } else {
            w
        }
    }
}

// ── The part ───────────────────────────────────────────────────────────────

/// The live part a request is resolved against.
pub(super) struct Part<'m> {
    model: &'m BRepModel,
    solid: SolidId,
    aag: AttributedAdjacencyGraph,
    tol: f64,
    /// The part's dimension table in its drawing conventions, read once when
    /// a callout or a pid adoption needs it.
    table: OnceCell<Vec<DimensionRecord>>,
    /// The scheme that table is stated by, on a sheet measured by one.
    scheme: Option<super::location_scheme::LocationScheme>,
}

impl<'m> Part<'m> {
    pub(super) fn new(model: &'m BRepModel, solid: SolidId) -> Result<Self, DimensionRefusal> {
        if model.solids.get(solid).is_none() {
            return Err(refuse(
                "part_gone",
                "the sheet's part is not in the model (it was deleted or its document closed)",
            ));
        }
        Ok(Self {
            model,
            solid,
            aag: attributed_adjacency_graph(model, solid),
            tol: model.tolerance().distance().max(1e-9),
            table: OnceCell::new(),
            scheme: None,
        })
    }

    /// The part as `drawing` measures it: by its location scheme, if it has one.
    fn on_sheet(
        model: &'m BRepModel,
        solid: SolidId,
        drawing: &Drawing,
    ) -> Result<Self, DimensionRefusal> {
        Ok(Self {
            scheme: super::location_scheme::applied(drawing).cloned(),
            ..Self::new(model, solid)?
        })
    }

    fn table(&self) -> &[DimensionRecord] {
        self.table.get_or_init(|| {
            super::location_scheme::table_by(self.model, self.solid, self.scheme.as_ref())
        })
    }

    /// The live face a recorded persistent id names, on this part.
    pub(super) fn face(&self, pid: &str) -> Result<u32, DimensionRefusal> {
        let gone = || {
            refuse(
                "gone",
                format!(
                    "the face recorded as {} is no longer on the part",
                    short(pid)
                ),
            )
        };
        let face = parse_pid(pid)
            .and_then(|p| self.model.face_by_pid(p))
            .ok_or_else(gone)?;
        if self.aag.node(face).is_none() {
            return Err(gone());
        }
        Ok(face)
    }

    pub(super) fn geometry(&self, face: u32) -> Option<&FaceGeometry> {
        self.aag.node(face).map(|n| &n.geometry)
    }

    /// The walls of the part's closed round holes, in face order.
    pub(super) fn bores(&self) -> Vec<u32> {
        let mut faces: Vec<u32> = super::arcs::closed_bore_faces(self.model, self.solid)
            .into_iter()
            .collect();
        faces.sort_unstable();
        faces
    }

    /// The persistent id of a live face of this part, as recorded.
    pub(super) fn pid_of(&self, face: u32) -> Result<String, DimensionRefusal> {
        if self.aag.node(face).is_none() {
            return Err(refuse(
                "not_on_part",
                format!("face {face} is not a face of the sheet's part"),
            ));
        }
        self.model
            .face_pids
            .get(&face)
            .copied()
            .map(pid_hex)
            .ok_or_else(|| {
                refuse(
                    "not_addressable",
                    format!(
                        "face {face} has no persistent id, so a dimension to it could not be \
                         found again after the sheet is rebuilt"
                    ),
                )
            })
    }

    fn box_centre(&self, face: u32) -> Option<V3> {
        let b = crate::queries::region::face_world_box(self.model, face)?;
        Some([
            0.5 * (b.min.x + b.max.x),
            0.5 * (b.min.y + b.max.y),
            0.5 * (b.min.z + b.max.z),
        ])
    }

    /// Points along an edge, from its start to its end. Every sample is
    /// read or the edge is refused: a sample that failed would shorten the
    /// edge (an arc's sweep, a line's middle) without a word.
    fn edge_samples(&self, edge: u32) -> Result<Vec<V3>, DimensionRefusal> {
        let e = self
            .model
            .edges
            .get(edge)
            .ok_or_else(|| refuse("gone", format!("edge {edge} is no longer on the part")))?;
        (0..=EDGE_SAMPLES)
            .map(|i| {
                e.evaluate(i as f64 / EDGE_SAMPLES as f64, &self.model.curves)
                    .map(|p| [p.x, p.y, p.z])
                    .map_err(|err| {
                        refuse(
                            "unreadable_edge",
                            format!(
                                "edge {edge} cannot be evaluated along its length ({err}): \
                                 nothing is measured from part of it"
                            ),
                        )
                    })
            })
            .collect()
    }

    /// Points along every edge of a face: what it reaches on a page.
    pub(super) fn face_outline(&self, face: u32) -> Result<Vec<V3>, DimensionRefusal> {
        let f = self
            .model
            .faces
            .get(face)
            .ok_or_else(|| refuse("gone", format!("face {face} is no longer on the part")))?;
        let mut points = Vec::new();
        for l in std::iter::once(f.outer_loop).chain(f.inner_loops.iter().copied()) {
            let edges = self.model.loops.get(l).map_or(&[][..], |l| &l.edges);
            for &e in edges {
                points.extend(self.edge_samples(e)?);
            }
        }
        Ok(points)
    }

    /// The live edges two faces share (seams excluded).
    fn edges_between(&self, a: u32, b: u32) -> Vec<u32> {
        if a == b {
            return Vec::new();
        }
        self.aag.arcs_between(a, b).iter().map(|x| x.edge).collect()
    }

    /// The edges two faces share, as runs: edges joined end to end (by a
    /// shared vertex) are one run -- one curve a seam or a split cut into
    /// pieces; runs apart are different edges of the part.
    fn edge_runs(&self, a: u32, b: u32) -> Vec<Vec<u32>> {
        let ends = |e: u32| {
            self.model
                .edges
                .get(e)
                .map(|x| [x.start_vertex, x.end_vertex])
        };
        let touches = |x: u32, y: u32| match (ends(x), ends(y)) {
            (Some(p), Some(q)) => p.iter().any(|v| q.contains(v)),
            _ => false,
        };
        let mut runs: Vec<Vec<u32>> = Vec::new();
        for e in self.edges_between(a, b) {
            let mut merged = vec![e];
            let mut i = 0;
            while i < runs.len() {
                if runs[i].iter().any(|o| touches(*o, e)) {
                    merged.extend(runs.remove(i));
                } else {
                    i += 1;
                }
            }
            runs.push(merged);
        }
        for r in &mut runs {
            r.sort_unstable();
        }
        runs.sort();
        runs
    }

    /// The edges ONE edge feature between faces `a` and `b` is: the run
    /// through the edge the record names by persistent id; named by its
    /// faces alone, the one run they share -- refused when they share runs
    /// apart (the request must name the edge).
    fn edge_run(&self, a: u32, b: u32, edge: Option<&str>) -> Result<Vec<u32>, DimensionRefusal> {
        let runs = self.edge_runs(a, b);
        if runs.is_empty() {
            return Err(refuse(
                "no_such_edge",
                format!("faces {a} and {b} no longer share an edge"),
            ));
        }
        if let Some(pid) = edge {
            let live = parse_pid(pid)
                .and_then(|p| self.model.edge_by_pid(p))
                .ok_or_else(|| {
                    refuse(
                        "gone",
                        format!(
                            "the edge recorded as {} is no longer on the part",
                            short(pid)
                        ),
                    )
                })?;
            return runs.into_iter().find(|r| r.contains(&live)).ok_or_else(|| {
                refuse(
                    "gone",
                    format!("edge {live} no longer lies between faces {a} and {b}"),
                )
            });
        }
        if runs.len() > 1 {
            let named: Vec<String> = runs
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|e| e.to_string())
                        .collect::<Vec<_>>()
                        .join("+")
                })
                .collect();
            return Err(refuse(
                "ambiguous_edge",
                format!(
                    "faces {a} and {b} meet in {} separate edges ({}): name the one meant by \
                     its id ({{type: edge, edge: <id>}})",
                    runs.len(),
                    named.join(", ")
                ),
            ));
        }
        Ok(runs.into_iter().next().unwrap_or_default())
    }

    /// The faces of the edges at a vertex.
    fn faces_at_vertex(&self, vertex: u32) -> BTreeSet<u32> {
        let mut faces = BTreeSet::new();
        for arc in &self.aag.arcs {
            if let Some(e) = self.model.edges.get(arc.edge) {
                if e.start_vertex == vertex || e.end_vertex == vertex {
                    faces.extend(arc.faces);
                }
            }
        }
        faces
    }

    /// The one vertex every face of `faces` has, when there is one.
    fn common_vertex(&self, faces: &[u32]) -> Option<u32> {
        let mut common: Option<BTreeSet<u32>> = None;
        for f in faces {
            let here = self.vertices_of(*f);
            common = Some(match common {
                None => here,
                Some(c) => c.intersection(&here).copied().collect(),
            });
        }
        let common = common?;
        let mut it = common.into_iter();
        match (it.next(), it.next()) {
            (Some(v), None) => Some(v),
            _ => None,
        }
    }

    /// The vertices of every edge of `face`.
    fn vertices_of(&self, face: u32) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for (arc, _) in self.aag.neighbours(face) {
            if let Some(e) = self.model.edges.get(arc.edge) {
                out.insert(e.start_vertex);
                out.insert(e.end_vertex);
            }
        }
        out
    }
}

fn short(pid: &str) -> &str {
    pid.get(..8).unwrap_or(pid)
}

fn kind_word(g: &FaceGeometry) -> &'static str {
    match g {
        FaceGeometry::Plane { .. } => "plane",
        FaceGeometry::Cylinder { .. } => "cylinder",
        FaceGeometry::Cone { .. } => "cone",
        FaceGeometry::Sphere { .. } => "sphere",
        FaceGeometry::Torus { .. } => "torus",
        FaceGeometry::Other { .. } => "free-form face",
    }
}

// ── Persisting a request ───────────────────────────────────────────────────

fn persist_feature(part: &Part, pick: &FeaturePick) -> Result<Feature, DimensionRefusal> {
    Ok(match pick {
        FeaturePick::Plane { face } => Feature::Plane {
            face: part.pid_of(*face)?,
        },
        FeaturePick::Axis { face } => Feature::Axis {
            face: part.pid_of(*face)?,
        },
        FeaturePick::Tangent { face, side } => Feature::Tangent {
            face: part.pid_of(*face)?,
            side: *side,
        },
        FeaturePick::Edge { edge, faces } => {
            // Picked by its id: its faces, and -- where they meet in more
            // than one edge -- its own persistent id (an edge without one is
            // then named by its faces alone, which a measurement refuses).
            let ([a, b], edge_pid) = match (edge, faces) {
                (Some(e), _) => {
                    let arc = part.aag.arcs.iter().find(|x| x.edge == *e).ok_or_else(|| {
                        refuse(
                            "no_such_edge",
                            format!("edge {e} is not an edge of the sheet's part"),
                        )
                    })?;
                    // Its own id only where its faces meet in more than one
                    // edge: elsewhere the faces name it, as stably as any
                    // face-keyed feature.
                    let [a, b] = arc.faces;
                    let ambiguous = part.edge_runs(a, b).len() > 1;
                    (
                        arc.faces,
                        ambiguous
                            .then(|| part.model.edge_pid(*e).map(pid_hex))
                            .flatten(),
                    )
                }
                (None, Some(f)) => (*f, None),
                (None, None) => {
                    return Err(refuse(
                        "bad_request",
                        "an edge is named by its id (edge) or its two faces (faces)",
                    ))
                }
            };
            if a == b {
                return Err(refuse(
                    "seam_edge",
                    format!("the edge lies inside face {a} (a seam): it bounds nothing"),
                ));
            }
            Feature::Edge {
                faces: sorted_pair(part.pid_of(a)?, part.pid_of(b)?),
                edge: edge_pid,
            }
        }
        FeaturePick::Vertex { vertex, faces } => {
            let faces: Vec<u32> =
                match (vertex, faces) {
                    (Some(v), _) => part.faces_at_vertex(*v).into_iter().collect(),
                    // Named by faces: the vertex they meet at, named by ALL
                    // its faces -- as it is named by its id.
                    (None, Some(f)) => match part.common_vertex(f) {
                        Some(v) => part.faces_at_vertex(v).into_iter().collect(),
                        None => f.clone(),
                    },
                    (None, None) => return Err(refuse(
                        "bad_request",
                        "a vertex is named by its id (vertex) or the faces that meet at it (faces)",
                    )),
                };
            if faces.len() < 2 {
                return Err(refuse(
                    "no_such_vertex",
                    "a vertex is where at least two faces of the part meet",
                ));
            }
            let mut pids = Vec::with_capacity(faces.len());
            for f in faces {
                pids.push(part.pid_of(f)?);
            }
            pids.sort();
            pids.dedup();
            Feature::Vertex { faces: pids }
        }
        FeaturePick::Rim { faces } => Feature::Rim {
            faces: sorted_pair(part.pid_of(faces[0])?, part.pid_of(faces[1])?),
        },
    })
}

/// Two faces as a feature records them: in one order, whichever order they
/// were named in, so one feature has one record.
fn sorted_pair(a: String, b: String) -> [String; 2] {
    if a <= b {
        [a, b]
    } else {
        [b, a]
    }
}

/// Is `a` the measurement `b` is, however it was named? Features are
/// recorded in one form ([`persist_feature`]); a length or an angle between
/// two features is the same whichever is named first.
fn same_measurement(a: &AddedSpec, b: &AddedSpec) -> bool {
    a == b
        || match (a, b) {
            (
                AddedSpec::Linear {
                    from: f1,
                    to: t1,
                    along: a1,
                },
                AddedSpec::Linear {
                    from: f2,
                    to: t2,
                    along: a2,
                },
            ) => a1 == a2 && f1 == t2 && t1 == f2,
            (
                AddedSpec::Angle {
                    from: f1,
                    to: t1,
                    opening: o1,
                },
                AddedSpec::Angle {
                    from: f2,
                    to: t2,
                    opening: o2,
                },
            ) => o1 == o2 && f1 == t2 && t1 == f2,
            _ => false,
        }
}

fn persist(part: &Part, req: &DimensionRequest) -> Result<AddedSpec, DimensionRefusal> {
    Ok(match req {
        DimensionRequest::Linear { from, to, along } => AddedSpec::Linear {
            from: persist_feature(part, from)?,
            to: persist_feature(part, to)?,
            along: *along,
        },
        DimensionRequest::Diameter { face } => AddedSpec::Diameter {
            face: part.pid_of(*face)?,
        },
        DimensionRequest::Radius { face } => AddedSpec::Radius {
            face: part.pid_of(*face)?,
        },
        DimensionRequest::Angle { from, to, opening } => AddedSpec::Angle {
            from: persist_feature(part, from)?,
            to: persist_feature(part, to)?,
            opening: *opening,
        },
        DimensionRequest::ConeAngle { face } => AddedSpec::ConeAngle {
            face: part.pid_of(*face)?,
        },
        DimensionRequest::ArcLength { edge } => {
            let edge = persist_feature(part, edge)?;
            if !matches!(edge, Feature::Edge { .. }) {
                return Err(refuse(
                    "not_an_edge",
                    "an arc length is measured along an edge: name it {type: edge, ...}",
                ));
            }
            AddedSpec::ArcLength { edge }
        }
        DimensionRequest::Callout { callout, face } => {
            if *callout == CalloutKind::Thread {
                return Err(refuse(
                    "no_thread_data",
                    "the kernel recognises no thread on a part (threads are not modelled in \
                     the B-Rep it reads), so it cannot state one. Write the designation as text \
                     after the hole's value (drawing_dimension_properties suffix); it is \
                     marked authored, not verified",
                ));
            }
            AddedSpec::Callout {
                callout: *callout,
                face: part.pid_of(*face)?,
            }
        }
    })
}

// ── Resolving a recorded feature ───────────────────────────────────────────

/// What a feature is on the live part.
#[derive(Debug, Clone, Copy)]
enum Locus {
    Plane { o: V3, n: V3 },
    Line { o: V3, k: V3 },
    Point { p: V3 },
    Circle { c: V3, k: V3, r: f64 },
    Tangent { o: V3, k: V3, r: f64, side: Side },
}

#[derive(Debug, Clone)]
struct Resolved {
    locus: Locus,
    faces: Vec<u32>,
    /// A point of the feature the dimension is drawn from (its middle).
    rep: V3,
    /// The feature in words, for refusals.
    what: String,
    /// A straight edge's two ends (empty for every other feature): where it
    /// can make a corner with another edge.
    ends: Vec<V3>,
}

fn foot(o: V3, k: V3, p: V3) -> V3 {
    add(o, scale(k, dot(sub(p, o), k)))
}

fn resolve(part: &Part, f: &Feature) -> Result<Resolved, DimensionRefusal> {
    match f {
        Feature::Plane { face } => {
            let id = part.face(face)?;
            match part.geometry(id) {
                Some(FaceGeometry::Plane { origin, normal }) => {
                    let n = unit(*normal)
                        .ok_or_else(|| refuse("degenerate", format!("face {id} has no normal")))?;
                    Ok(Resolved {
                        locus: Locus::Plane { o: *origin, n },
                        faces: vec![id],
                        rep: part.box_centre(id).unwrap_or(*origin),
                        what: format!("face {id} (plane)"),
                        ends: Vec::new(),
                    })
                }
                Some(g) => Err(refuse(
                    "not_a_plane",
                    format!(
                        "face {id} is a {}, not a plane: name its axis or a tangent",
                        kind_word(g)
                    ),
                )),
                None => Err(refuse("gone", format!("face {id} is gone"))),
            }
        }
        Feature::Axis { face } => {
            let id = part.face(face)?;
            let g = part
                .geometry(id)
                .ok_or_else(|| refuse("gone", format!("face {id} is gone")))?;
            let centre = part.box_centre(id);
            match g {
                FaceGeometry::Sphere { center, .. } => Ok(Resolved {
                    locus: Locus::Point { p: *center },
                    faces: vec![id],
                    rep: *center,
                    what: format!("the centre of face {id} (sphere)"),
                    ends: Vec::new(),
                }),
                _ => match g.axis_line().and_then(|(o, k)| Some((o, unit(k)?))) {
                    Some((o, k)) => Ok(Resolved {
                        locus: Locus::Line { o, k },
                        faces: vec![id],
                        rep: centre.map_or(o, |c| foot(o, k, c)),
                        what: format!("the axis of face {id} ({})", kind_word(g)),
                        ends: Vec::new(),
                    }),
                    None => Err(refuse(
                        "not_turned",
                        format!(
                            "face {id} is a {}: it has no axis (a cylinder, cone, torus or \
                             sphere has)",
                            kind_word(g)
                        ),
                    )),
                },
            }
        }
        Feature::Tangent { face, side } => {
            let id = part.face(face)?;
            match part.geometry(id) {
                Some(FaceGeometry::Cylinder {
                    origin,
                    axis,
                    radius,
                }) => {
                    let k = unit(*axis)
                        .ok_or_else(|| refuse("degenerate", format!("face {id} has no axis")))?;
                    Ok(Resolved {
                        locus: Locus::Tangent {
                            o: *origin,
                            k,
                            r: *radius,
                            side: *side,
                        },
                        faces: vec![id],
                        rep: part.box_centre(id).map_or(*origin, |c| foot(*origin, k, c)),
                        what: format!("a tangent of face {id} (cylinder)"),
                        ends: Vec::new(),
                    })
                }
                Some(g) => Err(refuse(
                    "not_a_cylinder",
                    format!(
                        "face {id} is a {}: only a cylinder has tangent lines a dimension \
                         runs to",
                        kind_word(g)
                    ),
                )),
                None => Err(refuse("gone", format!("face {id} is gone"))),
            }
        }
        Feature::Edge { faces, edge } => {
            let (a, b) = (part.face(&faces[0])?, part.face(&faces[1])?);
            // The edge picked (with the pieces of its own curve), never
            // every edge the two faces share.
            let run = part.edge_run(a, b, edge.as_deref())?;
            let mut samples: Vec<V3> = Vec::new();
            for e in &run {
                samples.extend(part.edge_samples(*e)?);
            }
            let what = format!("the edge between faces {a} and {b}");
            let locus = edge_locus(&samples, part.tol).ok_or_else(|| {
                refuse(
                    "edge_not_line_or_circle",
                    format!("{what} is neither straight nor a circle"),
                )
            })?;
            let (rep, ends) = match locus {
                Locus::Line { o, k } => {
                    // Its two ends: the samples farthest along it either way.
                    let along = |p: &V3| dot(sub(*p, o), k);
                    let by = |x: &&V3, y: &&V3| {
                        along(x)
                            .partial_cmp(&along(y))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    };
                    let lo = samples.iter().min_by(by).copied().unwrap_or(o);
                    let hi = samples.iter().max_by(by).copied().unwrap_or(o);
                    (scale(add(lo, hi), 0.5), vec![lo, hi])
                }
                _ => (samples.first().copied().unwrap_or([0.0; 3]), Vec::new()),
            };
            Ok(Resolved {
                locus,
                faces: vec![a, b],
                rep,
                what,
                ends,
            })
        }
        Feature::Vertex { faces } => {
            let mut ids = Vec::with_capacity(faces.len());
            for f in faces {
                ids.push(part.face(f)?);
            }
            let mut common: Option<BTreeSet<u32>> = None;
            for id in &ids {
                let here = part.vertices_of(*id);
                common = Some(match common {
                    None => here,
                    Some(c) => c.intersection(&here).copied().collect(),
                });
            }
            let common = common.unwrap_or_default();
            let what = format!(
                "the vertex where faces {} meet",
                ids.iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            // Two distinct vertices at one place are one point.
            let mut points: Vec<V3> = Vec::new();
            for v in common {
                if let Some(vx) = part.model.vertices.get(v) {
                    if !points
                        .iter()
                        .any(|p| norm(sub(*p, vx.position)) <= part.tol)
                    {
                        points.push(vx.position);
                    }
                }
            }
            match points.as_slice() {
                [p] => Ok(Resolved {
                    locus: Locus::Point { p: *p },
                    faces: ids,
                    rep: *p,
                    what,
                    ends: Vec::new(),
                }),
                [] => Err(refuse(
                    "no_such_vertex",
                    format!("{what}: those faces no longer meet at a vertex"),
                )),
                _ => Err(refuse(
                    "ambiguous_vertex",
                    format!(
                        "{what}: they meet at {} vertices; name one more face",
                        points.len()
                    ),
                )),
            }
        }
        Feature::Rim { faces } => {
            let (a, b) = (part.face(&faces[0])?, part.face(&faces[1])?);
            let turned = |id: u32| -> Result<(V3, V3), DimensionRefusal> {
                match part.geometry(id) {
                    Some(g @ (FaceGeometry::Cylinder { .. } | FaceGeometry::Cone { .. })) => g
                        .axis_line()
                        .and_then(|(o, k)| Some((o, unit(k)?)))
                        .ok_or_else(|| refuse("degenerate", format!("face {id} has no axis"))),
                    Some(g) => Err(refuse(
                        "not_turned",
                        format!(
                            "face {id} is a {}: a rim is where two coaxial cylinders or cones \
                             meet",
                            kind_word(g)
                        ),
                    )),
                    None => Err(refuse("gone", format!("face {id} is gone"))),
                }
            };
            let (o, k) = turned(a)?;
            let (o2, k2) = turned(b)?;
            let coaxial = dot(k, k2).abs() >= 1.0 - 1e-9 && norm(reject(sub(o2, o), k)) <= 1e-6;
            if !coaxial {
                return Err(refuse(
                    "not_coaxial",
                    format!("faces {a} and {b} are not coaxial: they meet in no rim"),
                ));
            }
            let rim = part
                .edges_between(a, b)
                .into_iter()
                .find_map(|e| rim_circle(part.model, e, o, k))
                .ok_or_else(|| {
                    refuse(
                        "no_rim",
                        format!("faces {a} and {b} do not meet in a circle"),
                    )
                })?;
            let c = add(o, scale(k, rim.station));
            Ok(Resolved {
                locus: Locus::Circle {
                    c,
                    k,
                    r: rim.radius,
                },
                faces: vec![a, b],
                rep: c,
                what: format!("the rim where faces {a} and {b} meet"),
                ends: Vec::new(),
            })
        }
    }
}

/// A straight line or a circle through `pts`, when they lie on one.
fn edge_locus(pts: &[V3], tol: f64) -> Option<Locus> {
    let first = *pts.first()?;
    let far = pts.iter().copied().max_by(|a, b| {
        norm(sub(*a, first))
            .partial_cmp(&norm(sub(*b, first)))
            .unwrap_or(std::cmp::Ordering::Equal)
    })?;
    let k = unit(sub(far, first))?;
    let slack = tol.max(1e-7) * 10.0;
    if pts.iter().all(|p| norm(reject(sub(*p, first), k)) <= slack) {
        return Some(Locus::Line { o: first, k });
    }
    // A circle: through the first point, the farthest from it, and the
    // point farthest from the chord between them.
    let mid = pts.iter().copied().max_by(|a, b| {
        norm(reject(sub(*a, first), k))
            .partial_cmp(&norm(reject(sub(*b, first), k)))
            .unwrap_or(std::cmp::Ordering::Equal)
    })?;
    let (u, w) = (sub(far, first), sub(mid, first));
    let n = cross(u, w);
    let nn = dot(n, n);
    if nn <= 1e-18 {
        return None;
    }
    // Circumcentre of first, far, mid.
    let c = add(
        first,
        scale(
            add(scale(cross(n, u), dot(w, w)), scale(cross(w, n), dot(u, u))),
            0.5 / nn,
        ),
    );
    let r = norm(sub(first, c));
    let k = unit(n)?;
    let ok = pts
        .iter()
        .all(|p| (norm(sub(*p, c)) - r).abs() <= slack && dot(sub(*p, c), k).abs() <= slack);
    ok.then_some(Locus::Circle { c, k, r })
}

// ── Measuring ──────────────────────────────────────────────────────────────

/// A measured dimension before it is put in a view.
#[derive(Debug, Clone)]
struct Measured {
    kind: &'static str,
    value: f64,
    unit: String,
    /// The label before the sheet's number style is applied.
    raw_label: String,
    p0: V3,
    p1: V3,
    entities: Vec<u32>,
    axis3: Option<V3>,
    dir3: Option<V3>,
}

fn dedup_faces(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut v: Vec<u32> = a.iter().chain(b.iter()).copied().collect();
    let mut seen = BTreeSet::new();
    v.retain(|f| seen.insert(*f));
    v
}

/// The direction a linear dimension measures along.
fn direction(
    along: Along,
    from: &Resolved,
    to: &Resolved,
    basis: &ViewBasis,
) -> Result<V3, DimensionRefusal> {
    let axis_of = |row: V3, word: &str| -> Result<V3, DimensionRefusal> {
        (0..3)
            .find(|&k| (row[k].abs() - 1.0).abs() <= 1e-9)
            .map(|k| {
                let mut e = [0.0; 3];
                e[k] = 1.0;
                e
            })
            .ok_or_else(|| {
                refuse(
                    "no_view_axis",
                    format!("this view draws no model axis {word}: name x, y or z, or aligned"),
                )
            })
    };
    let d = match along {
        Along::X => [1.0, 0.0, 0.0],
        Along::Y => [0.0, 1.0, 0.0],
        Along::Z => [0.0, 0.0, 1.0],
        Along::Horizontal => axis_of(basis.r0, "horizontally")?,
        Along::Vertical => axis_of(basis.r1, "vertically")?,
        Along::Aligned => aligned_direction(from, to)?,
    };
    Ok(canonical(d))
}

fn aligned_direction(from: &Resolved, to: &Resolved) -> Result<V3, DimensionRefusal> {
    use Locus::*;
    match (from.locus, to.locus) {
        (Plane { n, .. }, _) | (_, Plane { n, .. }) => Ok(n),
        (Tangent { .. }, _) | (_, Tangent { .. }) => Err(refuse(
            "direction_undefined",
            "a tangent line is measured along a principal axis (x, y, z, horizontal or \
             vertical) or square to a plane: name the direction",
        )),
        (Circle { .. }, _) | (_, Circle { .. }) => Err(refuse(
            "direction_undefined",
            "a rim or a circular edge is measured along its axis: name x, y, z, horizontal \
             or vertical",
        )),
        (Point { p }, Point { p: q }) => unit(sub(q, p)).ok_or_else(|| {
            refuse(
                "coincident",
                format!("{} and {} are one point", from.what, to.what),
            )
        }),
        (Point { p }, Line { o, k }) | (Line { o, k }, Point { p }) => unit(reject(sub(p, o), k))
            .ok_or_else(|| refuse("coincident", format!("{} lies on {}", from.what, to.what))),
        (Line { o, k }, Line { o: o2, k: k2 }) => {
            if dot(k, k2).abs() < 1.0 - 1e-9 {
                return Err(refuse(
                    "not_parallel",
                    format!(
                        "{} and {} are not parallel: no one distance separates them",
                        from.what, to.what
                    ),
                ));
            }
            unit(reject(sub(o2, o), k)).ok_or_else(|| {
                refuse(
                    "coincident",
                    format!("{} and {} are one line", from.what, to.what),
                )
            })
        }
    }
}

/// Where a feature stands along the unit direction `d`.
fn station(r: &Resolved, d: V3) -> Result<f64, DimensionRefusal> {
    let not_square = |how: &str| {
        refuse(
            "not_square",
            format!(
                "{} {how} the direction measured, so no one distance along it reaches it",
                r.what
            ),
        )
    };
    match r.locus {
        Locus::Plane { o, n } => {
            if dot(n, d).abs() >= 1.0 - PLANE_SQUARE {
                Ok(dot(o, d))
            } else {
                Err(not_square("is not square to"))
            }
        }
        Locus::Line { o, k } => {
            if dot(k, d).abs() <= AXIS_SQUARE {
                Ok(dot(o, d))
            } else {
                Err(not_square("does not run square to"))
            }
        }
        Locus::Point { p } => Ok(dot(p, d)),
        Locus::Circle { c, k, .. } => {
            if dot(k, d).abs() >= 1.0 - AXIS_SQUARE {
                Ok(dot(c, d))
            } else {
                Err(not_square("is a circle whose plane is not square to"))
            }
        }
        Locus::Tangent { o, k, r, side } => {
            if dot(k, d).abs() <= AXIS_SQUARE {
                Ok(dot(o, d)
                    + match side {
                        Side::Min => -r,
                        Side::Max => r,
                    })
            } else {
                Err(not_square("has an axis that is not square to"))
            }
        }
    }
}

/// The point a dimension to `r` is drawn from, along the unit direction `d`.
fn rep_point(r: &Resolved, d: V3, basis: &ViewBasis) -> V3 {
    match r.locus {
        Locus::Circle { c, k, r: radius } => add(c, scale(basis.across(k), radius)),
        Locus::Tangent {
            k, r: radius, side, ..
        } => {
            let s = match side {
                Side::Min => -radius,
                Side::Max => radius,
            };
            add(r.rep, scale(reject(d, k), s))
        }
        _ => r.rep,
    }
}

fn length_label(value: f64, unit: crate::units::LengthUnit) -> String {
    unit.format_len_bare(value)
}

fn measure_linear(
    part: &Part,
    from: &Feature,
    to: &Feature,
    along: Along,
    basis: &ViewBasis,
) -> Result<(Measured, f64, f64), DimensionRefusal> {
    let rf = resolve(part, from)?;
    let rt = resolve(part, to)?;
    let d = direction(along, &rf, &rt, basis)?;
    if !basis.shows_true(d) {
        return Err(refuse(
            "foreshortened",
            "this view does not show the measured direction at its true length (it looks \
             along it, or obliquely): the dimension would be drawn short of its value. Add it \
             in a view whose plane holds the direction",
        ));
    }
    let sf = station(&rf, d)?;
    let st = station(&rt, d)?;
    let value = (st - sf).abs();
    if value <= part.tol.max(1e-6) {
        return Err(refuse(
            "coincident",
            format!(
                "{} and {} stand at the same place along the direction: there is no distance",
                rf.what, rt.what
            ),
        ));
    }
    let rep = rep_point(&rt, d, basis);
    let at = dot(rep, d);
    let unit = part.model.document_unit();
    Ok((
        Measured {
            kind: "length",
            value,
            unit: unit.suffix().to_string(),
            raw_label: length_label(value, unit),
            p0: add(rep, scale(d, sf - at)),
            p1: add(rep, scale(d, st - at)),
            entities: dedup_faces(&rt.faces, &rf.faces),
            axis3: None,
            dir3: Some(d),
        },
        sf,
        st,
    ))
}

fn turned_face(
    part: &Part,
    pid: &str,
) -> Result<(u32, FaceGeometry, Option<V3>), DimensionRefusal> {
    let id = part.face(pid)?;
    let g = part
        .geometry(id)
        .cloned()
        .ok_or_else(|| refuse("gone", format!("face {id} is gone")))?;
    Ok((id, g, part.box_centre(id)))
}

fn measure_diameter(
    part: &Part,
    face: &str,
    basis: &ViewBasis,
) -> Result<Measured, DimensionRefusal> {
    let (id, g, centre) = turned_face(part, face)?;
    let unit = part.model.document_unit();
    match g {
        FaceGeometry::Cylinder {
            origin,
            axis,
            radius,
        } => {
            let k = unit_or(axis)?;
            let c = centre.map_or(origin, |p| foot(origin, k, p));
            let w = basis.across(k);
            let dia = 2.0 * radius;
            Ok(Measured {
                kind: "diameter",
                value: dia,
                unit: unit.suffix().to_string(),
                raw_label: format!("\u{00D8}{}", unit.format_len_bare(dia)),
                p0: add(c, scale(w, radius)),
                p1: sub(c, scale(w, radius)),
                entities: vec![id],
                axis3: Some(k),
                dir3: Some(w),
            })
        }
        FaceGeometry::Sphere { center, radius } => {
            let w = basis.across(basis.v);
            let dia = 2.0 * radius;
            Ok(Measured {
                kind: "diameter",
                value: dia,
                unit: unit.suffix().to_string(),
                raw_label: format!("S\u{00D8}{}", unit.format_len_bare(dia)),
                p0: add(center, scale(w, radius)),
                p1: sub(center, scale(w, radius)),
                entities: vec![id],
                axis3: None,
                dir3: Some(w),
            })
        }
        other => Err(refuse(
            "not_a_cylinder",
            format!(
                "face {id} is a {}: a diameter is measured on a cylinder or a sphere",
                kind_word(&other)
            ),
        )),
    }
}

fn unit_or(v: V3) -> Result<V3, DimensionRefusal> {
    unit(v).ok_or_else(|| refuse("degenerate", "the face has no axis"))
}

fn measure_radius(
    part: &Part,
    face: &str,
    basis: &ViewBasis,
) -> Result<Measured, DimensionRefusal> {
    let (id, g, centre) = turned_face(part, face)?;
    let doc_unit = part.model.document_unit();
    let (r, on_arc, axis_point, axis, prefix) = match g {
        FaceGeometry::Cylinder {
            origin,
            axis,
            radius,
        } => {
            let k = unit_or(axis)?;
            let mid = centre.unwrap_or(origin);
            let f = foot(origin, k, mid);
            let out = unit(reject(sub(mid, f), k)).unwrap_or_else(|| basis.across(k));
            (radius, add(f, scale(out, radius)), f, Some(k), "R")
        }
        FaceGeometry::Sphere { center, radius } => {
            let mid = centre.unwrap_or(center);
            let out = unit(sub(mid, center)).unwrap_or_else(|| basis.across(basis.v));
            (radius, add(center, scale(out, radius)), center, None, "SR")
        }
        FaceGeometry::Torus {
            center,
            axis,
            major_radius,
            minor_radius,
        } => {
            let k = unit_or(axis)?;
            let mid = centre.unwrap_or(center);
            let radial = unit(reject(sub(mid, center), k)).unwrap_or_else(|| basis.across(k));
            let q = add(center, scale(radial, major_radius));
            let out = unit(sub(mid, q)).unwrap_or(radial);
            (minor_radius, add(q, scale(out, minor_radius)), q, None, "R")
        }
        other => {
            return Err(refuse(
                "not_circular",
                format!(
                    "face {id} is a {}: a radius is measured on a cylinder, a sphere or a \
                     torus",
                    kind_word(&other)
                ),
            ))
        }
    };
    Ok(Measured {
        kind: "radius",
        value: r,
        unit: doc_unit.suffix().to_string(),
        raw_label: format!("{prefix}{}", doc_unit.format_len_bare(r)),
        p0: on_arc,
        p1: axis_point,
        entities: vec![id],
        axis3: axis,
        dir3: unit(sub(on_arc, axis_point)),
    })
}

fn angle_label(deg: f64) -> String {
    format!("{deg:.1}\u{00B0}")
}

/// Two features make two supplementary angles; which one the drawing states
/// is decided by the part where it can be: two faces that meet make the
/// wedge at their common edge (the material's at a convex edge, the
/// opening's at a concave one -- never the reflex side), two straight edges
/// that meet at a corner make the corner's angle. Where nothing decides it,
/// the request names it (`opening`) or is refused.
fn which_angle(
    rf: &Resolved,
    rt: &Resolved,
    theta: f64,
    decided: Option<f64>,
    opening: Option<AngleOpening>,
) -> Result<f64, DimensionRefusal> {
    if let Some(o) = opening {
        return Ok(o.pick(theta));
    }
    decided.ok_or_else(|| {
        let (a, b) = (
            AngleOpening::Acute.pick(theta).to_degrees(),
            AngleOpening::Obtuse.pick(theta).to_degrees(),
        );
        refuse(
            "ambiguous_angle",
            format!(
                "{} and {} do not meet at an edge or a corner: they make two angles, {a:.1}° \
                 and {b:.1}°. Name the one meant (opening: acute or obtuse)",
                rf.what, rt.what
            ),
        )
    })
}

fn measure_angle(
    part: &Part,
    from: &Feature,
    to: &Feature,
    opening: Option<AngleOpening>,
    basis: &ViewBasis,
) -> Result<Measured, DimensionRefusal> {
    let rf = resolve(part, from)?;
    let rt = resolve(part, to)?;
    let (deg, corner) = match (rf.locus, rt.locus) {
        (Locus::Plane { o: o1, n: n1 }, Locus::Plane { o: o2, n: n2 }) => {
            let c = dot(n1, n2).clamp(-1.0, 1.0);
            let between_normals = c.acos();
            if between_normals < 1e-6 || between_normals > std::f64::consts::PI - 1e-6 {
                return Err(refuse(
                    "parallel",
                    format!(
                        "{} and {} are parallel: they make no angle",
                        rf.what, rt.what
                    ),
                ));
            }
            if dot(n1, basis.v).abs() > IN_PLANE || dot(n2, basis.v).abs() > IN_PLANE {
                return Err(refuse(
                    "not_edge_on",
                    "this view does not see both faces edge-on: the angle between them would \
                     be drawn as another angle. Add it in the view that looks along their \
                     common edge",
                ));
            }
            // A point on both planes, nearest the faces' middles.
            let (h1, h2) = (dot(n1, o1), dot(n2, o2));
            let x = scale(
                add(scale(n1, h1 - h2 * c), scale(n2, h2 - h1 * c)),
                1.0 / (1.0 - c * c),
            );
            let l = unit(cross(n1, n2)).unwrap_or(basis.v);
            let m = scale(add(rf.rep, rt.rep), 0.5);
            // Faces that meet: the wedge at their common edge, whichever way
            // the edge turns.
            let meet = !part.edges_between(rf.faces[0], rt.faces[0]).is_empty();
            let decided = meet.then(|| std::f64::consts::PI - between_normals);
            let theta = which_angle(&rf, &rt, between_normals, decided, opening)?;
            (theta.to_degrees(), add(x, scale(l, dot(sub(m, x), l))))
        }
        (Locus::Line { o: o1, k: k1 }, Locus::Line { o: o2, k: k2 }) => {
            let c = dot(k1, k2).abs().clamp(0.0, 1.0);
            let between_lines = c.acos();
            if between_lines < 1e-6 {
                return Err(refuse(
                    "parallel",
                    format!(
                        "{} and {} are parallel: they make no angle",
                        rf.what, rt.what
                    ),
                ));
            }
            if dot(k1, basis.v).abs() > IN_PLANE || dot(k2, basis.v).abs() > IN_PLANE {
                return Err(refuse(
                    "not_in_view_plane",
                    "this view does not show both edges at their true length: the angle \
                     between them would be drawn as another angle",
                ));
            }
            // Where the two lines meet.
            let n = cross(k1, k2);
            let nn = dot(n, n);
            let w = sub(o2, o1);
            let t = dot(cross(w, k2), n) / nn;
            let s = dot(cross(w, k1), n) / nn;
            let p = add(o1, scale(k1, t));
            let q = add(o2, scale(k2, s));
            if norm(sub(p, q)) > part.tol.max(1e-6) * 10.0 {
                return Err(refuse(
                    "lines_do_not_meet",
                    format!(
                        "{} and {} do not meet: there is no one corner to measure the angle at",
                        rf.what, rt.what
                    ),
                ));
            }
            // Two edges that END where they meet make a corner: the angle
            // between the rays from it along each.
            let near = part.tol.max(1e-6) * 10.0;
            let ray = |r: &Resolved| -> Option<V3> {
                let [e0, e1] = r.ends.as_slice() else {
                    return None;
                };
                if norm(sub(*e0, p)) <= near {
                    unit(sub(*e1, p))
                } else if norm(sub(*e1, p)) <= near {
                    unit(sub(*e0, p))
                } else {
                    None
                }
            };
            let decided = match (ray(&rf), ray(&rt)) {
                (Some(r1), Some(r2)) => Some(dot(r1, r2).clamp(-1.0, 1.0).acos()),
                _ => None,
            };
            let theta = which_angle(&rf, &rt, between_lines, decided, opening)?;
            (theta.to_degrees(), p)
        }
        _ => {
            return Err(refuse(
                "mixed_angle",
                "an angle is measured between two planes or between two straight edges",
            ))
        }
    };
    Ok(Measured {
        kind: "angle",
        value: deg,
        unit: "deg".to_string(),
        raw_label: angle_label(deg),
        p0: corner,
        p1: corner,
        entities: dedup_faces(&rf.faces, &rt.faces),
        axis3: None,
        dir3: None,
    })
}

fn measure_cone_angle(
    part: &Part,
    face: &str,
    basis: &ViewBasis,
) -> Result<Measured, DimensionRefusal> {
    let (id, g, centre) = turned_face(part, face)?;
    let FaceGeometry::Cone {
        apex,
        axis,
        half_angle,
    } = g
    else {
        return Err(refuse(
            "not_a_cone",
            format!("face {id} is a {}, not a cone", kind_word(&g)),
        ));
    };
    let k = unit_or(axis)?;
    if dot(k, basis.v).abs() >= 1.0 - 1e-3 {
        return Err(refuse(
            "end_on",
            "this view sees the cone end-on: its angle does not show. Add it in a view that \
             shows the cone's side",
        ));
    }
    let mid = centre.unwrap_or(apex);
    let s = dot(sub(mid, apex), k);
    let w = basis.across(k);
    let on_side = add(add(apex, scale(k, s)), scale(w, s.abs() * half_angle.tan()));
    // The angle a drawing states for this cone, by the kernel's own rule
    // (`cone_angles`, the one the automatic sheet and its certificate use):
    // the included angle (a countersink's 90°, a drill point's 118°), or a
    // weld bevel's angle from its end face -- never the half-angle.
    let half = DimensionRecord {
        id: String::new(),
        kind: "angle".to_string(),
        value: half_angle.to_degrees(),
        unit: "deg".to_string(),
        label: String::new(),
        entities: vec![id],
        anchor: on_side,
        direction: k,
        axis: None,
        pid: None,
        datum: None,
    };
    let deg = super::cone_angles::apply_cone_angle_conventions(part.model, part.solid, vec![half])
        .pop()
        .map(|r| r.value)
        .ok_or_else(|| refuse("degenerate", format!("face {id}'s angle could not be read")))?;
    Ok(Measured {
        kind: "angle",
        value: deg,
        unit: "deg".to_string(),
        raw_label: angle_label(deg),
        p0: on_side,
        p1: on_side,
        entities: vec![id],
        axis3: None,
        dir3: Some(k),
    })
}

fn measure_arc_length(
    part: &Part,
    edge: &Feature,
    basis: &ViewBasis,
) -> Result<Measured, DimensionRefusal> {
    let Feature::Edge { faces, edge } = edge else {
        return Err(refuse(
            "not_an_edge",
            "an arc length is measured along an edge",
        ));
    };
    let (a, b) = (part.face(&faces[0])?, part.face(&faces[1])?);
    // The arc picked: its edge and the pieces joined to it end to end (a
    // cylinder's seam splits one arc) -- never an arc the two faces share
    // elsewhere. They must lie on ONE circle, and their sweeps add up.
    let run = part.edge_run(a, b, edge.as_deref())?;
    let per_edge: Vec<Vec<V3>> = run
        .iter()
        .map(|e| part.edge_samples(*e))
        .collect::<Result<_, _>>()?;
    let all: Vec<V3> = per_edge.iter().flatten().copied().collect();
    let Some(Locus::Circle { c, k, r }) = edge_locus(&all, part.tol) else {
        return Err(refuse(
            "not_an_arc",
            format!("the edge between faces {a} and {b} is not a circular arc"),
        ));
    };
    if dot(k, basis.v).abs() < 1.0 - AXIS_SQUARE {
        return Err(refuse(
            "arc_not_true_shape",
            "this view does not see the arc square on: its length would be drawn along \
             another curve. Add it in the view that looks along the arc's axis",
        ));
    }
    let sweep_of = |pts: &[V3]| -> Option<f64> {
        let e1 = unit(sub(*pts.first()?, c))?;
        let e2 = cross(k, e1);
        let mut total = 0.0;
        let mut prev = 0.0_f64;
        for p in &pts[1..] {
            let q = sub(*p, c);
            let ang = dot(q, e2).atan2(dot(q, e1));
            let mut step = ang - prev;
            while step > std::f64::consts::PI {
                step -= std::f64::consts::TAU;
            }
            while step < -std::f64::consts::PI {
                step += std::f64::consts::TAU;
            }
            total += step;
            prev = ang;
        }
        Some(total.abs())
    };
    let mut sweep = 0.0;
    for pts in &per_edge {
        let closed = pts.len() > 2 && norm(sub(pts[0], pts[pts.len() - 1])) <= part.tol;
        sweep += if closed {
            std::f64::consts::TAU
        } else {
            sweep_of(pts).ok_or_else(|| refuse("degenerate", "the arc has no radius"))?
        };
    }
    if sweep >= std::f64::consts::TAU - 1e-6 {
        return Err(refuse(
            "closed_circle",
            "the edge is a whole circle: it is stated by its diameter, not an arc length",
        ));
    }
    let length = r * sweep;
    // The leader touches the middle of the longest piece.
    let longest = per_edge
        .iter()
        .max_by(|x, y| {
            sweep_of(x)
                .unwrap_or(0.0)
                .partial_cmp(&sweep_of(y).unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
        .unwrap_or_default();
    let mid = longest
        .get(longest.len() / 2)
        .copied()
        .ok_or_else(|| refuse("degenerate", "the arc has no points"))?;
    let unit = part.model.document_unit();
    Ok(Measured {
        kind: "arc_length",
        value: length,
        unit: unit.suffix().to_string(),
        raw_label: format!("\u{2312}{}", unit.format_len_bare(length)),
        p0: mid,
        p1: mid,
        entities: vec![a, b],
        axis3: Some(k),
        dir3: None,
    })
}

/// A callout of the part's own recognition, as a record of its dimension
/// table: the record of `callout`'s kind whose faces include `face`.
fn callout_record(
    part: &Part,
    callout: CalloutKind,
    face: &str,
    basis: &ViewBasis,
) -> Result<DimensionRecord, DimensionRefusal> {
    let id = part.face(face)?;
    let unit = part.model.document_unit();
    match callout {
        CalloutKind::Hole => {
            let stacks = super::hole_features::recognize_hole_stacks(part.model, part.solid);
            let st = stacks
                .iter()
                .find(|s| s.faces().contains(&id))
                .ok_or_else(|| {
                    refuse(
                        "not_a_hole",
                        format!("face {id} is not a face of a hole the kernel recognises"),
                    )
                })?;
            let d = st.entry_diameter();
            let w = basis.across(st.axis);
            Ok(DimensionRecord {
                id: String::new(),
                kind: "hole_callout".into(),
                value: d,
                unit: unit.suffix().to_string(),
                label: st.label(),
                entities: st.faces(),
                anchor: add(st.entry_point, scale(w, 0.5 * d)),
                direction: w,
                axis: Some(st.axis),
                pid: None,
                datum: None,
            })
        }
        CalloutKind::Pattern | CalloutKind::Pcd | CalloutKind::Chamfer => {
            let (kind, counted, none) = match callout {
                CalloutKind::Pattern => (
                    "hole_callout",
                    true,
                    "is not in a hole pattern or bolt circle the kernel recognises",
                ),
                CalloutKind::Pcd => (
                    "pcd",
                    false,
                    "is not a hole of a bolt circle the kernel recognises",
                ),
                _ => ("chamfer", false, "is not a chamfer the kernel recognises"),
            };
            part.table()
                .iter()
                .find(|r| {
                    r.kind == kind
                        && r.entities.contains(&id)
                        && (!counted || r.label.contains('\u{00D7}'))
                })
                .cloned()
                .ok_or_else(|| {
                    refuse(
                        match callout {
                            CalloutKind::Pattern => "not_in_pattern",
                            CalloutKind::Pcd => "not_on_bolt_circle",
                            _ => "not_a_chamfer",
                        },
                        format!("face {id} {none}"),
                    )
                })
        }
        CalloutKind::Thread => Err(refuse(
            "no_thread_data",
            "the kernel recognises no thread on a part",
        )),
    }
}

/// Measure `spec` on the live part and draw it in a view of `projection`.
fn measure(
    part: &Part,
    spec: &AddedSpec,
    projection: ProjectionType,
) -> Result<Dimension2d, DimensionRefusal> {
    let basis = view_basis(projection);
    let m = match spec {
        AddedSpec::Linear { from, to, along } => measure_linear(part, from, to, *along, &basis)?.0,
        AddedSpec::Diameter { face } => measure_diameter(part, face, &basis)?,
        AddedSpec::Radius { face } => measure_radius(part, face, &basis)?,
        AddedSpec::Angle { from, to, opening } => measure_angle(part, from, to, *opening, &basis)?,
        AddedSpec::ConeAngle { face } => measure_cone_angle(part, face, &basis)?,
        AddedSpec::ArcLength { edge } => measure_arc_length(part, edge, &basis)?,
        AddedSpec::Callout { callout, face } => {
            let rec = callout_record(part, *callout, face, &basis)?;
            let mut dims = super::dimensioning::project_records(part.model, vec![rec], projection);
            return dims.pop().ok_or_else(|| {
                refuse(
                    "not_drawable",
                    "the callout could not be drawn in this view",
                )
            });
        }
    };
    let unit = part.model.document_unit();
    Ok(Dimension2d {
        id: String::new(),
        kind: m.kind.to_string(),
        value: m.value,
        unit: m.unit,
        label: super::dimensioning::drafting_number_text(&m.raw_label, unit),
        a: project_point(projection, p3(m.p0)),
        b: project_point(projection, p3(m.p1)),
        entities: m.entities,
        axis3: m.axis3,
        dir3: m.dir3,
        pid: None,
        datum: None,
        tolerance: None,
        key: None,
        members: Vec::new(),
        member_points: Vec::new(),
        chain_from: None,
    })
}

/// When this dimension restates a record of the part's table (same kind,
/// same faces, same value), it carries that record's identity: its durable
/// id, and -- for a feature's size (a diameter, a radius, an angle) -- the
/// direction it is recorded along. The certificate then counts the table's
/// dimension as stated by it, and the layout check sees a second statement
/// of a size the sheet already states as the repetition it is.
fn adopt_record(part: &Part, dim: &mut Dimension2d) {
    let mut mine = dim.entities.clone();
    mine.sort_unstable();
    let Some(r) = part.table().iter().find(|r| {
        let mut theirs = r.entities.clone();
        theirs.sort_unstable();
        r.kind == dim.kind && theirs == mine && (r.value - dim.value).abs() <= 1e-6
    }) else {
        return;
    };
    dim.pid = r.pid.clone();
    if matches!(dim.kind.as_str(), "diameter" | "radius" | "angle") {
        if let Some(d) = unit(r.direction) {
            dim.dir3 = Some(d);
        }
    }
}

/// The solid a sheet draws.
pub(crate) fn sheet_solid(drawing: &Drawing) -> Option<SolidId> {
    drawing.views.first().map(|v| {
        let ViewSource::Part { solid_id, .. } = v.source;
        solid_id
    })
}

pub(super) fn view_index(drawing: &Drawing, view: &str) -> Result<usize, DimensionRefusal> {
    let key = view.trim();
    let key = key.strip_prefix("view:").unwrap_or(key);
    if let Ok(id) = Uuid::parse_str(key) {
        if let Some(i) = drawing.views.iter().position(|v| v.id.0 == id) {
            return Ok(i);
        }
    }
    drawing
        .views
        .iter()
        .position(|v| v.name.eq_ignore_ascii_case(key))
        .ok_or_else(|| {
            let names: Vec<&str> = drawing.views.iter().map(|v| v.name.as_str()).collect();
            refuse(
                "no_such_view",
                format!(
                    "no view '{key}' on this sheet (views: {})",
                    names.join(", ")
                ),
            )
        })
}

/// The name of the view an added dimension records (by its id, or -- a
/// record from before views were recorded by id -- its name).
pub(crate) fn view_label(drawing: &Drawing, view: &str) -> String {
    view_index(drawing, view)
        .map(|i| drawing.views[i].name.clone())
        .unwrap_or_else(|_| view.to_string())
}

/// One added dimension drawn: measured on `part`, put in its view.
fn draw_one(
    part: &Part,
    drawing: &Drawing,
    key: &str,
    added: &AddedDimension,
) -> Result<(usize, Dimension2d), DimensionRefusal> {
    let vi = view_index(drawing, &added.view)?;
    let mut dim = measure(part, &added.spec, drawing.views[vi].projection)?;
    dim.id = added.id.clone();
    dim.key = Some(key.to_string());
    adopt_record(part, &mut dim);
    Ok((vi, dim))
}

/// The outcome of drawing one record.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Materialized {
    pub key: String,
    pub id: String,
    /// `None` when it is on its view; else why it is not.
    pub refused: Option<DimensionRefusal>,
    /// True for an edit that reshapes an automatic dimension (a chain
    /// restyle, an undone count) rather than an added dimension.
    pub reshape: bool,
}

/// Put every added dimension (or only `only`) on its view of `drawing`,
/// measured on the live `model` -- moved into the sheet's drawn frame when
/// it was drawn in one. A record that no longer measures is left off its
/// view (the certificate reports it dangling) and returned with the reason.
/// Also re-applies the edits that reshape the automatic dimensions: a chain
/// restyle and an uncounted callout. Idempotent: what it drew before is
/// replaced.
pub fn materialize_added_dimensions(
    model: &BRepModel,
    drawing: &mut Drawing,
    only: Option<&BTreeSet<String>>,
) -> Vec<Materialized> {
    let reshapes = drawing
        .dimension_edits
        .values()
        .any(|e| e.uncounted || e.style == Some(DimStyle::Chain));
    if drawing.added_dimensions.is_empty() && !reshapes {
        return Vec::new();
    }
    if sheet_solid(drawing).is_none() {
        return Vec::new();
    }
    match framed_model(model, drawing) {
        Ok(framed) => materialize_in_frame(framed.model(), drawing, only),
        // Nothing is measured on the part where it does not stand for this
        // sheet: every record is left off its view, with why.
        Err(r) => {
            let wanted: Vec<(String, String)> = drawing
                .added_dimensions
                .iter()
                .filter(|(k, _)| only.is_none_or(|o| o.contains(*k)))
                .map(|(k, a)| (k.clone(), a.id.clone()))
                .collect();
            for v in &mut drawing.views {
                v.dimensions.retain(|d| {
                    !d.key
                        .as_deref()
                        .is_some_and(|k| wanted.iter().any(|(w, _)| w == k))
                });
            }
            // The chains and undone counts cannot be restated either: each
            // is named, never skipped without a word.
            let reshapes: Vec<(String, String)> = drawing
                .dimension_edits
                .iter()
                .filter(|(_, e)| e.uncounted || e.style == Some(DimStyle::Chain))
                .map(|(k, _)| {
                    let id = drawing
                        .find_dimension(k)
                        .map_or(k.clone(), |d| d.id.clone());
                    (k.clone(), id)
                })
                .collect();
            wanted
                .into_iter()
                .map(|(key, id)| (key, id, false))
                .chain(reshapes.into_iter().map(|(key, id)| (key, id, true)))
                .map(|(key, id, reshape)| Materialized {
                    key,
                    id,
                    refused: Some(r.clone()),
                    reshape,
                })
                .collect()
        }
    }
}

/// [`materialize_added_dimensions`] against a model already in the sheet's
/// frame (a caller that drew the sheet on a framed copy of the model).
pub fn materialize_added_dimensions_in_frame(
    framed: &BRepModel,
    drawing: &mut Drawing,
    only: Option<&BTreeSet<String>>,
) -> Vec<Materialized> {
    materialize_in_frame(framed, drawing, only)
}

/// [`materialize_added_dimensions`] against a model already in the sheet's
/// frame.
pub(crate) fn materialize_in_frame(
    model: &BRepModel,
    drawing: &mut Drawing,
    only: Option<&BTreeSet<String>>,
) -> Vec<Materialized> {
    let Some(solid) = sheet_solid(drawing) else {
        return Vec::new();
    };
    let _adjacency = AdjacencyCacheScope::enter(model);
    let part = Part::on_sheet(model, solid, drawing);
    // Reshape the automatic dimensions first: an uncounted callout's members
    // come back, a chain restyle restates its locations.
    if let Ok(part) = &part {
        uncount_heads(part, drawing, only);
        apply_chains(part, drawing, &BTreeSet::new());
    }

    let wanted: Vec<(String, AddedDimension)> = drawing
        .added_dimensions
        .iter()
        .filter(|(k, _)| only.is_none_or(|o| o.contains(*k)))
        .map(|(k, a)| (k.clone(), a.clone()))
        .collect();
    let mut out = Vec::with_capacity(wanted.len());
    for (key, added) in wanted {
        for v in &mut drawing.views {
            v.dimensions
                .retain(|d| d.key.as_deref() != Some(key.as_str()));
        }
        let drawn = match &part {
            Ok(part) => draw_one(part, drawing, &key, &added),
            Err(r) => Err(r.clone()),
        };
        match drawn {
            Ok((vi, dim)) => {
                drawing.views[vi].dimensions.push(dim);
                out.push(Materialized {
                    key,
                    id: added.id,
                    refused: None,
                    reshape: false,
                });
            }
            Err(r) => out.push(Materialized {
                key,
                id: added.id,
                refused: Some(r),
                reshape: false,
            }),
        }
    }
    out
}

// ── Reshaping automatic dimensions (chain restyle, uncount) ────────────────

/// A counted callout whose count was undone (`uncounted`): its members are
/// re-stated one by one, projected from the table into its view, and its own
/// label loses the count.
fn uncount_heads(part: &Part, drawing: &mut Drawing, only: Option<&BTreeSet<String>>) {
    let heads: Vec<(usize, usize)> = drawing
        .views
        .iter()
        .enumerate()
        .flat_map(|(vi, v)| {
            v.dimensions
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    d.members.len() >= 2
                        && d.key.as_ref().is_some_and(|k| {
                            only.is_none_or(|o| o.contains(k))
                                && drawing.dimension_edits.get(k).is_some_and(|e| e.uncounted)
                        })
                })
                .map(move |(di, _)| (vi, di))
        })
        .collect();
    if heads.is_empty() {
        return;
    }
    let by_identity: BTreeMap<String, &DimensionRecord> = part
        .table()
        .iter()
        .map(|r| (super::dimensioning::record_identity(r), r))
        .collect();
    let mut restated: Vec<(usize, Vec<Dimension2d>)> = Vec::new();
    for &(vi, di) in &heads {
        let head = &drawing.views[vi].dimensions[di];
        let own = super::dimensioning::dimension_identity(head);
        let records: Vec<DimensionRecord> = head
            .members
            .iter()
            .filter(|m| **m != own)
            .filter_map(|m| by_identity.get(m).map(|r| (*r).clone()))
            .collect();
        let mut dims =
            super::dimensioning::project_records(part.model, records, drawing.views[vi].projection);
        // A member already on the sheet (it was restated before) is not
        // added twice.
        dims.retain(|d| {
            !drawing.views[vi]
                .dimensions
                .iter()
                .any(|o| o.key.is_some() && o.key == d.key)
        });
        restated.push((vi, dims));
    }
    for &(vi, di) in &heads {
        let head = &mut drawing.views[vi].dimensions[di];
        let prefix = super::dimensioning::count_prefix(head.members.len());
        if let Some(rest) = head.label.strip_prefix(prefix.as_str()) {
            head.label = rest.to_string();
        }
        head.members.clear();
        head.member_points.clear();
    }
    for (vi, dims) in restated {
        drawing.views[vi].dimensions.extend(dims);
    }
}

/// Locations restyled as a CHAIN: each location whose edit is
/// `style: chain` with `chain_after` is restated from the location that
/// names -- its value the difference of the two locations' distances from
/// their datum, its line from the end of that one's
/// ([`Dimension2d::chain_from`]); the certificate re-measures both ends.
/// Every chained location, and every one in `released` (taken out of a
/// chain now), is first restated from its datum, from the part's table by
/// its durable id: the same records give the same sheet whether they are
/// applied to a sheet already chained (live) or to the automatic sheet (a
/// rebuild from the history). A chain the sheet makes itself (a detail
/// view's) is not touched.
fn apply_chains(part: &Part, drawing: &mut Drawing, released: &BTreeSet<String>) {
    let chained: BTreeSet<String> = drawing
        .dimension_edits
        .iter()
        .filter(|(_, e)| e.style == Some(DimStyle::Chain))
        .map(|(k, _)| k.clone())
        .collect();
    let mut restate = chained.clone();
    restate.extend(released.iter().cloned());
    restate_chained(part, drawing, &restate);
    let links: BTreeMap<String, String> = drawing
        .dimension_edits
        .iter()
        .filter(|(k, e)| chained.contains(*k) && e.chain_after.is_some())
        .filter_map(|(k, e)| Some((k.clone(), e.chain_after.clone()?)))
        .collect();
    if links.is_empty() {
        return;
    }
    let doc_unit = drawing.document_unit;
    for v in &mut drawing.views {
        // Every location's distance from its datum and end, before any link.
        let at: BTreeMap<String, (f64, [f64; 2], Option<String>)> = v
            .dimensions
            .iter()
            .filter_map(|d| Some((d.key.clone()?, (d.value, d.b, d.pid.clone()))))
            .collect();
        for d in &mut v.dimensions {
            let Some(prev) = d.key.as_ref().and_then(|k| links.get(k)) else {
                continue;
            };
            let Some((prev_value, prev_end, Some(prev_pid))) = at.get(prev) else {
                continue;
            };
            let link = (d.value - prev_value).abs();
            d.chain_from = Some(prev_pid.clone());
            d.value = link;
            d.label = number_label(&d.label, link, doc_unit);
            d.a = *prev_end;
        }
    }
}

/// Each chained location keyed in `keys` restated from its datum again: its
/// value and ends re-derived from the part's table by its durable id.
fn restate_chained(part: &Part, drawing: &mut Drawing, keys: &BTreeSet<String>) {
    let any = drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .any(|d| d.chain_from.is_some() && d.key.as_ref().is_some_and(|k| keys.contains(k)));
    if !any {
        return;
    }
    let doc_unit = drawing.document_unit;
    let by_pid: BTreeMap<String, DimensionRecord> = part
        .table()
        .iter()
        .filter_map(|r| Some((r.pid.clone()?, r.clone())))
        .collect();
    for v in &mut drawing.views {
        let projection = v.projection;
        // A chained location the part's table no longer has cannot be stated
        // from its datum: it leaves the sheet (the edit authored on it reads
        // dangling, its feature owed) -- exactly as a sheet rebuilt from the
        // part, which never draws it -- and is never relinked from the link
        // it printed.
        v.dimensions.retain(|d| {
            d.chain_from.is_none()
                || !d.key.as_ref().is_some_and(|k| keys.contains(k))
                || d.pid.as_ref().is_some_and(|p| by_pid.contains_key(p))
        });
        for d in &mut v.dimensions {
            if d.chain_from.is_none() || !d.key.as_ref().is_some_and(|k| keys.contains(k)) {
                continue;
            }
            let Some(rec) = d.pid.as_ref().and_then(|p| by_pid.get(p)) else {
                continue;
            };
            if let Some(p) =
                super::dimensioning::project_records(part.model, vec![rec.clone()], projection)
                    .pop()
            {
                d.label = number_label(&d.label, p.value, doc_unit);
                d.value = p.value;
                d.a = p.a;
                d.b = p.b;
                d.chain_from = None;
            }
        }
    }
}

/// A location's label for `value`, in the form its label had: a reference
/// dimension the sheet prints in parentheses ("(38)") stays one.
fn number_label(was: &str, value: f64, unit: crate::units::LengthUnit) -> String {
    if super::station_graph::is_reference_label(was) {
        super::station_graph::reference_label(value, unit)
    } else {
        super::dimensioning::drafting_number_text(&unit.format_len_bare(value), unit)
    }
}
// ── Certificate ─────────────────────────────────────────────────────────────

/// What the certificate learns from re-measuring one added dimension on the
/// live model (already in the sheet's frame).
pub(crate) enum LiveMeasure {
    /// It measures; its value and label now.
    Measured { value: f64, label: String },
    /// It does not measure; whether because something is GONE.
    Refused(DimensionRefusal),
}

/// Re-measure an added dimension on the live model, in view `view`.
pub(crate) fn live_measure(
    model: &BRepModel,
    solid: Option<SolidId>,
    drawing: &Drawing,
    added: &AddedDimension,
) -> LiveMeasure {
    let Some(solid) = solid else {
        return LiveMeasure::Refused(refuse("part_gone", "the sheet draws no part"));
    };
    let part = match Part::on_sheet(model, solid, drawing) {
        Ok(p) => p,
        Err(r) => return LiveMeasure::Refused(r),
    };
    let vi = match view_index(drawing, &added.view) {
        Ok(vi) => vi,
        Err(r) => return LiveMeasure::Refused(r),
    };
    match measure(&part, &added.spec, drawing.views[vi].projection) {
        Ok(d) => LiveMeasure::Measured {
            value: d.value,
            label: d.label,
        },
        Err(r) => LiveMeasure::Refused(r),
    }
}

// ── Plans ──────────────────────────────────────────────────────────────────

/// A change to a sheet's dimensions planned on a copy: the candidate sheet
/// (its added dimensions measured onto it), the edit the history records,
/// what was done in words, and the dimension ids it touched.
#[derive(Debug, Clone)]
pub struct DimensionPlan {
    pub drawing: Drawing,
    pub edit: LayoutEdit,
    pub done: String,
    pub dimensions: Vec<String>,
}

/// The live model as a sheet is measured on: as it is, or moved into the
/// frame the sheet was drawn in.
pub(super) enum Framed<'m> {
    AsItIs(&'m BRepModel),
    Moved(BRepModel),
}

impl Framed<'_> {
    pub(super) fn model(&self) -> &BRepModel {
        match self {
            Framed::AsItIs(m) => m,
            Framed::Moved(m) => m,
        }
    }
}

/// The part a sheet measures on: the live model, moved into the frame the
/// sheet was drawn in when it was drawn in one. When that move cannot be
/// made, refused ([`super::part_frame::model_in_drawn_frame`]): a squared
/// sheet's sizes are never measured on the unsquared part.
pub(super) fn framed_model<'m>(
    model: &'m BRepModel,
    drawing: &Drawing,
) -> Result<Framed<'m>, DimensionRefusal> {
    let Some(frame) = &drawing.drawn_frame else {
        return Ok(Framed::AsItIs(model));
    };
    let solid =
        sheet_solid(drawing).ok_or_else(|| refuse("part_gone", "the sheet draws no part"))?;
    if model.solids.get(solid).is_none() {
        return Err(refuse(
            "part_gone",
            "the sheet's part is not in the model (it was deleted or its document closed)",
        ));
    }
    super::part_frame::model_in_drawn_frame(model, solid, frame)
        .map(Framed::Moved)
        .ok_or_else(|| {
            refuse(
                "frame_failed",
                "the sheet is drawn in the part's own frame (squared, or its placement \
                 undone) and the part could not be moved into that frame now: nothing is \
                 measured on the part where it sits",
            )
        })
}

/// The id a new added dimension takes on the sheet: `a` and the start of its
/// key, longer when that is taken.
fn fresh_id(drawing: &Drawing, key: &str, taken: &BTreeSet<String>) -> String {
    let hex: String = key.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    for len in [6, 8, 12, 32] {
        let id = format!("a{}", &hex[..len.min(hex.len())]);
        let used = taken.contains(&id)
            || drawing
                .views
                .iter()
                .flat_map(|v| v.dimensions.iter())
                .any(|d| d.id == id)
            || drawing.added_dimensions.values().any(|a| a.id == id);
        if !used {
            return id;
        }
    }
    format!("a{hex}")
}

/// The live model in the sheet's frame, the part on it and its adjacency
/// cache: what every plan measures on.
fn with_part<T>(
    model: &BRepModel,
    before: &Drawing,
    f: impl FnOnce(&BRepModel, &Part) -> Result<T, DimensionRefusal>,
) -> Result<T, DimensionRefusal> {
    let solid =
        sheet_solid(before).ok_or_else(|| refuse("part_gone", "the sheet draws no part"))?;
    let framed = framed_model(model, before)?;
    let m = framed.model();
    let _adjacency = AdjacencyCacheScope::enter(m);
    let part = Part::on_sheet(m, solid, before)?;
    f(m, &part)
}

/// Apply `edit` to a copy of `before`, measure what it adds on `framed` (the
/// live model already in the sheet's frame), and refuse when an added
/// dimension does not measure.
fn candidate(
    framed: &BRepModel,
    before: &Drawing,
    edit: &LayoutEdit,
    touched: &BTreeSet<String>,
) -> Result<Drawing, DimensionRefusal> {
    let mut cand = before.clone();
    cand.apply_layout_edit(edit)
        .map_err(|e| refuse("bad_edit", e.to_string()))?;
    let outcome = materialize_in_frame(framed, &mut cand, Some(touched));
    if let Some(r) = outcome.into_iter().find_map(|m| m.refused) {
        return Err(r);
    }
    Ok(cand)
}

/// Does a hole-table row or a hole callout already STATE the size `dim`
/// would (a hole callout, a diameter or a radius of a stated bore)? The
/// table is not a dimension, so the sheet's own duplicate check (the
/// drawing policy's `std.iso129_1.dimension_once`, over the layout check's
/// redundant dimensions) cannot see it; every other repetition is that
/// rule's to judge -- a person may waive it, an agent may not.
fn already_stated(before: &Drawing, dim: &Dimension2d) -> Option<String> {
    if !matches!(dim.kind.as_str(), "hole_callout" | "diameter" | "radius") {
        return None;
    }
    let stated = super::sheet_certificate::stated_bore_faces(before);
    dim.entities.iter().any(|f| stated.contains(f)).then(|| {
        "the hole table or a hole callout on the sheet states this hole's size".to_string()
    })
}

fn on_sheet<'d>(drawing: &'d Drawing, key: &str) -> Option<&'d Dimension2d> {
    drawing
        .views
        .iter()
        .flat_map(|v| v.dimensions.iter())
        .find(|d| d.key.as_deref() == Some(key))
}

/// Add one dimension to view `view` (C1, C2, C4).
pub fn plan_add(
    model: &BRepModel,
    before: &Drawing,
    view: &str,
    request: &DimensionRequest,
    by: &str,
) -> Result<DimensionPlan, DimensionRefusal> {
    let vi = view_index(before, view)?;
    let view_name = before.views[vi].name.clone();
    // Recorded by the view's stable id, never its name: a view renamed keeps
    // what was added to it, and another view given its old name adopts none.
    let view_key = before.views[vi].id.0.to_string();
    with_part(model, before, |m, part| {
        let spec = persist(part, request)?;
        if let Some((k, existing)) = measuring(before, &view_key, &spec, None) {
            return Err(already_added(before, k, existing));
        }
        // What it would state, measured now: a statement the sheet already
        // makes is not made twice (ISO 129-1).
        let probe = measure(part, &spec, before.views[vi].projection)?;
        if let Some(by) = already_stated(before, &probe) {
            return Err(refuse(
                "already_stated",
                format!(
                    "the sheet states this already: {by}. Move or restyle that one instead \
                     (drawing_move_dimension), or remove it first"
                ),
            ));
        }
        let key = free_key(before, &view_key, &spec, &BTreeSet::new());
        let id = fresh_id(before, &key, &BTreeSet::new());
        let added = AddedDimension {
            id: id.clone(),
            view: view_key.clone(),
            spec,
            group: None,
            by: by.trim().to_string(),
        };
        let edit = LayoutEdit {
            added_dimensions: vec![KeyedAddedDimension {
                key: key.clone(),
                dimension: Some(added),
            }],
            ..LayoutEdit::default()
        };
        let touched: BTreeSet<String> = [key.clone()].into();
        let drawing = candidate(m, before, &edit, &touched)?;
        let label = on_sheet(&drawing, &key)
            .map(|d| d.label.clone())
            .unwrap_or_default();
        Ok(DimensionPlan {
            drawing,
            edit,
            done: format!("added {label} on {view_name} ({id}), measured by the kernel"),
            dimensions: vec![id],
        })
    })
}

/// A dimension added already: refused, naming the one that measures it (and
/// how to bring it back when it is suppressed).
fn already_added(drawing: &Drawing, key: &str, existing: &AddedDimension) -> DimensionRefusal {
    let suppressed = drawing
        .dimension_edits
        .get(key)
        .is_some_and(|e| e.suppressed.is_some());
    refuse(
        "already_added",
        if suppressed {
            format!(
                "this dimension is already on {} as {}, suppressed: bring it back with \
                 drawing_restore_dimension",
                view_label(drawing, &existing.view),
                existing.id
            )
        } else {
            format!(
                "this dimension is already on {} as {}: move or restyle that one instead",
                view_label(drawing, &existing.view),
                existing.id
            )
        },
    )
}

/// Add a group of linear dimensions from one datum feature through
/// `features`, along `along`, in view `view` (C3).
pub fn plan_add_group(
    model: &BRepModel,
    before: &Drawing,
    view: &str,
    datum: &FeaturePick,
    features: &[FeaturePick],
    along: Along,
    style: GroupStyle,
    by: &str,
) -> Result<DimensionPlan, DimensionRefusal> {
    if features.is_empty() {
        return Err(refuse(
            "bad_request",
            "a group names at least one feature besides its datum",
        ));
    }
    let vi = view_index(before, view)?;
    let view_name = before.views[vi].name.clone();
    with_part(model, before, |m, part| {
        plan_group_on(
            m, part, before, vi, &view_name, datum, features, along, style, by,
        )
    })
}

/// [`plan_add_group`] on the part in the sheet's frame.
#[allow(clippy::too_many_arguments)]
fn plan_group_on(
    m: &BRepModel,
    part: &Part,
    before: &Drawing,
    vi: usize,
    view_name: &str,
    datum: &FeaturePick,
    features: &[FeaturePick],
    along: Along,
    style: GroupStyle,
    by: &str,
) -> Result<DimensionPlan, DimensionRefusal> {
    let view_key = before.views[vi].id.0.to_string();
    let datum = persist_feature(part, datum)?;
    let mut picked: Vec<Feature> = Vec::with_capacity(features.len());
    for (i, f) in features.iter().enumerate() {
        let f = persist_feature(part, f)?;
        // Each feature is stated once: a feature named twice (or the datum
        // named again) would be two records under one key.
        if f == datum || picked.contains(&f) {
            return Err(refuse(
                "duplicate_feature",
                format!(
                    "feature {} of the group is named {}: each feature of a group is named \
                     once, and not its datum",
                    i + 1,
                    if f == datum {
                        "as the datum too"
                    } else {
                        "twice"
                    }
                ),
            ));
        }
        picked.push(f);
    }
    let group_key = {
        let mut buf = view_name.to_uppercase().into_bytes();
        buf.extend(serde_json::to_vec(&(&datum, &picked, along)).unwrap_or_default());
        Uuid::new_v5(&ADDED_KEY_NS, &buf).hyphenated().to_string()
    };
    let specs = group_specs(
        part,
        view_name,
        &before.views[vi].projection,
        &datum,
        &picked,
        along,
        style,
    )?;
    let mut edit = LayoutEdit::default();
    let mut ids = Vec::new();
    let mut taken = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for (order, spec) in specs.into_iter().enumerate() {
        if let Some((k, existing)) = measuring(before, &view_key, &spec, None) {
            return Err(already_added(before, k, existing));
        }
        let key = free_key(before, &view_key, &spec, &keys);
        keys.insert(key.clone());
        let id = fresh_id(before, &key, &taken);
        taken.insert(id.clone());
        ids.push(id.clone());
        edit.added_dimensions.push(KeyedAddedDimension {
            key: key.clone(),
            dimension: Some(AddedDimension {
                id,
                view: view_key.clone(),
                spec,
                group: Some(GroupMember {
                    group: group_key.clone(),
                    style,
                    order,
                }),
                by: by.trim().to_string(),
            }),
        });
        if style == GroupStyle::Ordinate {
            edit.dimension_edits.push(KeyedDimensionEdit {
                key,
                edit: DimensionEdit {
                    style: Some(DimStyle::Ordinate),
                    ..DimensionEdit::default()
                },
            });
        }
    }
    let touched: BTreeSet<String> = edit
        .added_dimensions
        .iter()
        .map(|k| k.key.clone())
        .collect();
    let drawing = candidate(m, before, &edit, &touched)?;
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "added a {} group of {} dimension(s) on {view_name} ({})",
            style_word(style),
            ids.len(),
            ids.join(", ")
        ),
        dimensions: ids,
    })
}

fn style_word(s: GroupStyle) -> &'static str {
    match s {
        GroupStyle::Baseline => "baseline",
        GroupStyle::Chain => "chain",
        GroupStyle::Ordinate => "ordinate",
    }
}

/// The linear specs of a group: every feature from the datum (baseline,
/// ordinate), or each from the one before it, nearest the datum first
/// (chain). A chain whose features stand on both sides of the datum is
/// refused: it is two chains.
fn group_specs(
    part: &Part,
    view_name: &str,
    projection: &ProjectionType,
    datum: &Feature,
    features: &[Feature],
    along: Along,
    style: GroupStyle,
) -> Result<Vec<AddedSpec>, DimensionRefusal> {
    let basis = view_basis(*projection);
    let mut stations: Vec<(f64, &Feature)> = Vec::with_capacity(features.len());
    let mut datum_at = 0.0;
    for (i, f) in features.iter().enumerate() {
        let (_, sf, st) = measure_linear(part, datum, f, along, &basis).map_err(|r| {
            refuse(
                r.reason,
                format!(
                    "feature {} of the group on {view_name}: {}",
                    i + 1,
                    r.message
                ),
            )
        })?;
        datum_at = sf;
        stations.push((st, f));
    }
    let linear = |from: &Feature, to: &Feature| AddedSpec::Linear {
        from: from.clone(),
        to: to.clone(),
        along,
    };
    match style {
        GroupStyle::Baseline | GroupStyle::Ordinate => {
            Ok(features.iter().map(|f| linear(datum, f)).collect())
        }
        GroupStyle::Chain => {
            let above = stations.iter().any(|(s, _)| *s > datum_at);
            let below = stations.iter().any(|(s, _)| *s < datum_at);
            if above && below {
                return Err(refuse(
                    "both_sides",
                    "the features stand on both sides of the datum: a chain runs one way \
                     from it -- make one group per side",
                ));
            }
            stations.sort_by(|a, b| {
                (a.0 - datum_at)
                    .abs()
                    .partial_cmp(&(b.0 - datum_at).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let mut out = Vec::with_capacity(stations.len());
            let mut prev = datum;
            for (_, f) in &stations {
                out.push(linear(prev, f));
                prev = f;
            }
            Ok(out)
        }
    }
}

/// Take an ADDED dimension off the sheet for good: its record and what was
/// authored on it. Works on one that is dangling too. An automatic dimension
/// is refused: it is the model's, taken off by a signed suppression.
pub fn plan_delete(before: &Drawing, dim: &str) -> Result<DimensionPlan, DimensionRefusal> {
    let (key, added) = find_added(before, dim)?;
    let edit = LayoutEdit {
        added_dimensions: vec![KeyedAddedDimension {
            key: key.clone(),
            dimension: None,
        }],
        dimension_edits: before
            .dimension_edits
            .contains_key(&key)
            .then(|| KeyedDimensionEdit {
                key: key.clone(),
                edit: DimensionEdit::default(),
            })
            .into_iter()
            .collect(),
        ..LayoutEdit::default()
    };
    let mut drawing = before.clone();
    drawing
        .apply_layout_edit(&edit)
        .map_err(|e| refuse("bad_edit", e.to_string()))?;
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "deleted the added dimension {} from {}",
            added.id,
            view_label(before, &added.view)
        ),
        dimensions: vec![added.id],
    })
}

/// The added dimension `dim` names (its id or key), or why it is not one.
fn find_added(drawing: &Drawing, dim: &str) -> Result<(String, AddedDimension), DimensionRefusal> {
    let dim = dim.trim();
    if let Some((k, a)) = drawing
        .added_dimensions
        .iter()
        .find(|(k, a)| a.id == dim || k.as_str() == dim)
    {
        return Ok((k.clone(), a.clone()));
    }
    match drawing.find_dimension(dim) {
        Some(d) => Err(refuse(
            "not_added",
            format!(
                "dimension {} is the automatic sheet's, measured from the model's table: \
                 take it off with drawing_remove_dimension (a signed suppression) and add the \
                 one you want with drawing_add_dimension",
                d.id
            ),
        )),
        None => Err(refuse(
            "no_such_dimension",
            format!("no dimension '{dim}' on this sheet"),
        )),
    }
}

/// What a reattach names: the new features of the same kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReattachRequest {
    #[serde(default)]
    pub from: Option<FeaturePick>,
    #[serde(default)]
    pub to: Option<FeaturePick>,
    #[serde(default)]
    pub along: Option<Along>,
    #[serde(default)]
    pub face: Option<u32>,
    #[serde(default)]
    pub edge: Option<FeaturePick>,
}

/// Point an ADDED dimension at other features of the same kind, re-measured
/// (C11). Its id and key stay, so what was authored on it stays with it.
pub fn plan_reattach(
    model: &BRepModel,
    before: &Drawing,
    dim: &str,
    request: &ReattachRequest,
) -> Result<DimensionPlan, DimensionRefusal> {
    let (key, added) = find_added(before, dim)?;
    if added.group.is_some() {
        return Err(refuse(
            "in_group",
            format!(
                "{} is a member of a group: restyle the group (drawing_restyle_dimensions) or \
                 delete it and add the group again",
                added.id
            ),
        ));
    }
    with_part(model, before, |m, part| {
        reattach_on(m, part, before, &key, &added, request)
    })
}

/// [`plan_reattach`] of the record `added` (keyed `key`) on the part in the
/// sheet's frame.
fn reattach_on(
    m: &BRepModel,
    part: &Part,
    before: &Drawing,
    key: &str,
    added: &AddedDimension,
    request: &ReattachRequest,
) -> Result<DimensionPlan, DimensionRefusal> {
    let need = |what: &str| {
        refuse(
            "kind_mismatch",
            format!(
                "{} is a {} dimension: reattach it with {what}",
                added.id,
                added.spec.kind_name()
            ),
        )
    };
    let spec = match &added.spec {
        AddedSpec::Linear { from, to, along } => AddedSpec::Linear {
            from: match &request.from {
                Some(p) => persist_feature(part, p)?,
                None => from.clone(),
            },
            to: match &request.to {
                Some(p) => persist_feature(part, p)?,
                None => to.clone(),
            },
            along: request.along.unwrap_or(*along),
        },
        AddedSpec::Angle { from, to, opening } => AddedSpec::Angle {
            from: match &request.from {
                Some(p) => persist_feature(part, p)?,
                None => from.clone(),
            },
            to: match &request.to {
                Some(p) => persist_feature(part, p)?,
                None => to.clone(),
            },
            opening: *opening,
        },
        AddedSpec::Diameter { .. } => AddedSpec::Diameter {
            face: part.pid_of(request.face.ok_or_else(|| need("a face"))?)?,
        },
        AddedSpec::Radius { .. } => AddedSpec::Radius {
            face: part.pid_of(request.face.ok_or_else(|| need("a face"))?)?,
        },
        AddedSpec::ConeAngle { .. } => AddedSpec::ConeAngle {
            face: part.pid_of(request.face.ok_or_else(|| need("a face"))?)?,
        },
        AddedSpec::ArcLength { .. } => AddedSpec::ArcLength {
            edge: persist_feature(part, request.edge.as_ref().ok_or_else(|| need("an edge"))?)?,
        },
        AddedSpec::Callout { callout, .. } => AddedSpec::Callout {
            callout: *callout,
            face: part.pid_of(request.face.ok_or_else(|| need("a face"))?)?,
        },
    };
    if same_measurement(&spec, &added.spec) {
        return Err(refuse(
            "unchanged",
            format!("{} already measures those features", added.id),
        ));
    }
    // Onto what another added dimension measures: that would state it twice.
    if let Some((k, existing)) = measuring(before, &added.view, &spec, Some(key)) {
        return Err(already_added(before, k, existing));
    }
    let old = on_sheet(before, key).map(|d| d.label.clone());
    let edit = LayoutEdit {
        added_dimensions: vec![KeyedAddedDimension {
            key: key.to_string(),
            dimension: Some(AddedDimension {
                spec,
                ..added.clone()
            }),
        }],
        ..LayoutEdit::default()
    };
    let touched: BTreeSet<String> = [key.to_string()].into();
    let drawing = candidate(m, before, &edit, &touched)?;
    let new = on_sheet(&drawing, key).map(|d| d.label.clone());
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "reattached {} ({} -> {}), re-measured by the kernel",
            added.id,
            old.unwrap_or_else(|| "not drawn".to_string()),
            new.unwrap_or_default()
        ),
        dimensions: vec![added.id.clone()],
    })
}

/// Bring back a suppressed dimension (C10): the inverse of
/// `drawing_remove_dimension`. What else was authored on it stays.
pub fn plan_restore(before: &Drawing, dim: &str) -> Result<DimensionPlan, DimensionRefusal> {
    let dim = dim.trim();
    let key = before
        .find_dimension(dim)
        .and_then(|d| d.key.clone())
        .or_else(|| {
            before
                .dimension_edits
                .contains_key(dim)
                .then(|| dim.to_string())
        })
        .ok_or_else(|| {
            refuse(
                "no_such_dimension",
                format!(
                    "no dimension '{dim}' on this sheet (drawing_suppressed_dimensions lists \
                     what can be restored)"
                ),
            )
        })?;
    let mut edit = before
        .dimension_edits
        .get(&key)
        .cloned()
        .unwrap_or_default();
    let Some(waiver) = edit.suppressed.take() else {
        return Err(refuse(
            "not_suppressed",
            format!("dimension {dim} is not suppressed: it is on the sheet already"),
        ));
    };
    if let Some(r) = restore_conflict(before, &key) {
        return Err(r);
    }
    let plan_edit = LayoutEdit {
        dimension_edits: vec![KeyedDimensionEdit {
            key: key.clone(),
            edit,
        }],
        ..LayoutEdit::default()
    };
    let mut drawing = before.clone();
    drawing
        .apply_layout_edit(&plan_edit)
        .map_err(|e| refuse("bad_edit", e.to_string()))?;
    let id = drawing
        .find_dimension(&key)
        .map(|d| d.id.clone())
        .unwrap_or_else(|| key.clone());
    Ok(DimensionPlan {
        drawing,
        edit: plan_edit,
        done: format!("restored {id} (suppressed by {})", waiver.by),
        dimensions: vec![id],
    })
}

/// One suppressed dimension, as the list reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SuppressedDimension {
    /// Its id on the sheet, when it is on a view.
    pub id: Option<String>,
    pub key: String,
    pub view: Option<String>,
    pub kind: Option<String>,
    pub label: Option<String>,
    pub by: String,
    pub reason: String,
    /// Suppressed by someone who cannot sign for it (an agent): still owed
    /// by the sheet until a person signs (rules audit B5).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_person: bool,
}

/// Every dimension taken off the sheet by a suppression (C10): a person's
/// signed waiver, or one awaiting a person.
pub fn suppressed_dimensions(drawing: &Drawing) -> Vec<SuppressedDimension> {
    drawing
        .dimension_edits
        .iter()
        .filter_map(|(key, e)| {
            let w = e.suppressed.as_ref()?;
            let found = drawing.views.iter().find_map(|v| {
                v.dimensions
                    .iter()
                    .find(|d| d.key.as_deref() == Some(key.as_str()))
                    .map(|d| (v.name.clone(), d))
            });
            Some(SuppressedDimension {
                id: found.as_ref().map(|(_, d)| d.id.clone()),
                key: key.clone(),
                view: found.as_ref().map(|(v, _)| v.clone()),
                kind: found.as_ref().map(|(_, d)| d.kind.clone()),
                label: found.as_ref().map(|(_, d)| d.label.clone()),
                by: w.by.clone(),
                reason: w.reason.clone(),
                awaiting_person: w.awaiting_person,
            })
        })
        .collect()
}

/// What a restyle selects: dimension ids, or every location of a view
/// measured along one axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestyleRequest {
    #[serde(default)]
    pub dimensions: Vec<String>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub along: Option<Along>,
    pub style: GroupStyle,
}

/// Restyle a group of locations as baseline, chain or ordinate (C8).
///
/// * Added dimensions of ONE group are restated: their specs rewritten from
///   the group's datum (baseline, ordinate) or each from the one before
///   (chain), re-measured.
/// * Automatic locations (from one datum along one axis) keep what they
///   measure: ordinate and baseline are a style of their ink; a chain
///   restates each from the one before (`chain_from`), which the certificate
///   re-measures at both ends.
pub fn plan_restyle(
    model: &BRepModel,
    before: &Drawing,
    request: &RestyleRequest,
) -> Result<DimensionPlan, DimensionRefusal> {
    let selected = select_for_restyle(before, request)?;
    let added: Vec<&(String, AddedDimension)> =
        selected.iter().filter_map(|s| s.added.as_ref()).collect();
    if !added.is_empty() && added.len() != selected.len() {
        return Err(refuse(
            "mixed_selection",
            "the selection mixes added dimensions with the automatic sheet's: restyle each \
             set on its own",
        ));
    }
    if !added.is_empty() {
        return restyle_added_group(model, before, &added, request.style);
    }
    restyle_automatic(model, before, &selected, request.style)
}

struct Selected {
    key: String,
    id: String,
    added: Option<(String, AddedDimension)>,
}

fn select_for_restyle(
    before: &Drawing,
    request: &RestyleRequest,
) -> Result<Vec<Selected>, DimensionRefusal> {
    let mut out: Vec<Selected> = Vec::new();
    let mut push = |d: &Dimension2d| -> Result<(), DimensionRefusal> {
        let key = d.key.clone().ok_or_else(|| {
            refuse(
                "not_addressable",
                format!(
                    "dimension {} has no persistent identity, so a restyle of it could not be \
                     recorded",
                    d.id
                ),
            )
        })?;
        if out.iter().any(|s| s.key == key) {
            return Ok(());
        }
        let added = before
            .added_dimensions
            .get(&key)
            .map(|a| (key.clone(), a.clone()));
        out.push(Selected {
            key,
            id: d.id.clone(),
            added,
        });
        Ok(())
    };
    if !request.dimensions.is_empty() {
        for id in &request.dimensions {
            let d = before.find_dimension(id).ok_or_else(|| {
                refuse(
                    "no_such_dimension",
                    format!("no dimension '{id}' on this sheet"),
                )
            })?;
            // Off the sheet: passed over, as a restyle of a whole view does.
            if d.key.as_deref().is_some_and(|k| is_suppressed(before, k)) {
                continue;
            }
            push(d)?;
        }
    } else {
        let view = request.view.as_deref().ok_or_else(|| {
            refuse(
                "bad_request",
                "name the dimensions to restyle, or a view and the axis they run along",
            )
        })?;
        let vi = view_index(before, view)?;
        let along = request.along.ok_or_else(|| {
            refuse(
                "bad_request",
                "a whole view is restyled along one axis: name along (x, y or z)",
            )
        })?;
        let axis = match along {
            Along::X => [1.0, 0.0, 0.0],
            Along::Y => [0.0, 1.0, 0.0],
            Along::Z => [0.0, 0.0, 1.0],
            _ => {
                return Err(refuse(
                    "bad_request",
                    "a whole view is restyled along x, y or z",
                ))
            }
        };
        let suppressed = |d: &Dimension2d| {
            d.key
                .as_ref()
                .and_then(|k| before.dimension_edits.get(k))
                .is_some_and(|e| e.suppressed.is_some())
        };
        let dims: Vec<&Dimension2d> = before.views[vi]
            .dimensions
            .iter()
            .filter(|d| {
                matches!(d.kind.as_str(), "position" | "length" | "location")
                    && !suppressed(d)
                    && d.dir3
                        .is_some_and(|v| unit(v).is_some_and(|u| dot(u, axis).abs() >= 1.0 - 1e-9))
                    && (d.kind == "position"
                        || before
                            .added_dimensions
                            .contains_key(d.key.as_deref().unwrap_or("")))
            })
            .collect();
        for d in dims {
            push(d)?;
        }
    }
    if out.len() < 2 {
        return Err(refuse(
            "too_few",
            "a restyle needs at least two locations from one datum",
        ));
    }
    Ok(out)
}

fn restyle_added_group(
    model: &BRepModel,
    before: &Drawing,
    members: &[&(String, AddedDimension)],
    style: GroupStyle,
) -> Result<DimensionPlan, DimensionRefusal> {
    let group = members[0].1.group.clone().ok_or_else(|| {
        refuse(
            "not_a_group",
            "these added dimensions were not added as a group (drawing_add_dimension_group)",
        )
    })?;
    // The whole group, in its order.
    let mut all: Vec<(String, AddedDimension)> = before
        .added_dimensions
        .iter()
        .filter(|(_, a)| a.group.as_ref().is_some_and(|g| g.group == group.group))
        .map(|(k, a)| (k.clone(), a.clone()))
        .collect();
    if members
        .iter()
        .any(|(_, a)| a.group.as_ref().map(|g| &g.group) != Some(&group.group))
    {
        return Err(refuse(
            "mixed_selection",
            "the selection spans more than one group: restyle one group at a time",
        ));
    }
    all.sort_by_key(|(_, a)| a.group.as_ref().map_or(0, |g| g.order));
    if group.style == style {
        return Err(refuse(
            "unchanged",
            format!("the group is already {}", style_word(style)),
        ));
    }
    // The datum and the features, from the recorded specs: each record ends
    // at its own feature; the datum is the one start that is no member's
    // feature (every start, in a baseline; the first link's, in a chain).
    let mut starts: Vec<Feature> = Vec::new();
    let mut features: Vec<Feature> = Vec::new();
    let mut along = Along::Aligned;
    for (_, a) in &all {
        let AddedSpec::Linear {
            from,
            to,
            along: al,
        } = &a.spec
        else {
            return Err(refuse(
                "not_linear",
                "only a group of linear dimensions is restyled",
            ));
        };
        starts.push(from.clone());
        along = *al;
        features.push(to.clone());
    }
    let datum = starts
        .into_iter()
        .find(|s| !features.contains(s))
        .ok_or_else(|| refuse("too_few", "the group has no datum"))?;
    let vi = view_index(before, &all[0].1.view)?;
    with_part(model, before, |m, part| {
        let specs = group_specs(
            part,
            &before.views[vi].name,
            &before.views[vi].projection,
            &datum,
            &features,
            along,
            style,
        )?;
        restyle_group_records(m, before, &all, specs, &group, style)
    })
}

/// The feature a linear spec ends at (`to`): a group member's own feature.
fn linear_end(spec: &AddedSpec) -> Option<&Feature> {
    match spec {
        AddedSpec::Linear { to, .. } => Some(to),
        _ => None,
    }
}

/// The group's records restated with `specs`: each keeps its key and id
/// (what was authored on it stays with it) and its feature.
fn restyle_group_records(
    m: &BRepModel,
    before: &Drawing,
    all: &[(String, AddedDimension)],
    specs: Vec<AddedSpec>,
    group: &GroupMember,
    style: GroupStyle,
) -> Result<DimensionPlan, DimensionRefusal> {
    let mut edit = LayoutEdit::default();
    let mut ids = Vec::new();
    // Each record keeps ITS feature: paired with the restated spec that
    // ends at the feature the record ends at (a chain lists its specs
    // nearest the datum first, not in the records' order), so what was
    // authored on a record stays on the length it was written for.
    let mut pool: Vec<AddedSpec> = specs;
    let mut paired: Vec<AddedSpec> = Vec::with_capacity(all.len());
    for (_, a) in all {
        let ends = linear_end(&a.spec);
        let at = pool
            .iter()
            .position(|s| ends.is_some() && linear_end(s) == ends)
            .ok_or_else(|| {
                refuse(
                    "not_a_group",
                    format!("{} does not end at a feature of its group", a.id),
                )
            })?;
        paired.push(pool.remove(at));
    }
    for ((key, a), spec) in all.iter().zip(paired) {
        // A link restated onto what an added dimension outside the group
        // measures would state it twice.
        if let Some((k, existing)) = before.added_dimensions.iter().find(|(k, o)| {
            !all.iter().any(|(g, _)| g == *k)
                && o.view == a.view
                && same_measurement(&o.spec, &spec)
        }) {
            return Err(already_added(before, k, existing));
        }
        ids.push(a.id.clone());
        edit.added_dimensions.push(KeyedAddedDimension {
            key: key.clone(),
            dimension: Some(AddedDimension {
                spec,
                group: Some(GroupMember {
                    style,
                    ..a.group.clone().unwrap_or(GroupMember {
                        group: group.group.clone(),
                        style,
                        order: 0,
                    })
                }),
                ..a.clone()
            }),
        });
        let mut e = before.dimension_edits.get(key).cloned().unwrap_or_default();
        e.style = (style == GroupStyle::Ordinate).then_some(DimStyle::Ordinate);
        e.chain_after = None;
        edit.dimension_edits.push(KeyedDimensionEdit {
            key: key.clone(),
            edit: e,
        });
    }
    let touched: BTreeSet<String> = all.iter().map(|(k, _)| k.clone()).collect();
    let drawing = candidate(m, before, &edit, &touched)?;
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "restyled the group ({}) {} -> {}, re-measured by the kernel",
            ids.join(", "),
            style_word(group.style),
            style_word(style)
        ),
        dimensions: ids,
    })
}

fn restyle_automatic(
    model: &BRepModel,
    before: &Drawing,
    selected: &[Selected],
    style: GroupStyle,
) -> Result<DimensionPlan, DimensionRefusal> {
    // One datum, one axis: the condition a chain's re-measurement rests on.
    let dims: Vec<&Dimension2d> = selected
        .iter()
        .filter_map(|s| before.find_dimension(&s.key))
        .collect();
    let mut origin: Option<(V3, V3)> = None;
    for d in &dims {
        let (Some(datum), Some(dir), "position") = (&d.datum, d.dir3, d.kind.as_str()) else {
            return Err(refuse(
                "not_one_datum",
                format!(
                    "{} is not a location measured from a datum: only locations from one \
                     datum along one axis are restyled",
                    d.id
                ),
            ));
        };
        let axis = unit(dir)
            .map(canonical)
            .ok_or_else(|| refuse("not_one_datum", format!("{} has no direction", d.id)))?;
        match origin {
            None => origin = Some((datum.origin, axis)),
            Some((o, a)) => {
                if norm(sub(o, datum.origin)) > 1e-6 || dot(a, axis) < 1.0 - 1e-9 {
                    return Err(refuse(
                        "not_one_datum",
                        "the locations are not measured from one datum along one axis",
                    ));
                }
            }
        }
        if style == GroupStyle::Chain && d.pid.is_none() {
            return Err(refuse(
                "not_addressable",
                format!(
                    "{} has no durable id: a chain link to it could not be re-measured",
                    d.id
                ),
            ));
        }
    }
    let views: BTreeSet<&str> = selected
        .iter()
        .filter_map(|s| {
            before.views.iter().find_map(|v| {
                v.dimensions
                    .iter()
                    .any(|d| d.key.as_deref() == Some(s.key.as_str()))
                    .then_some(v.name.as_str())
            })
        })
        .collect();
    if views.len() > 1 {
        return Err(refuse(
            "mixed_selection",
            "the locations are in more than one view: restyle each view's on its own",
        ));
    }
    let target = match style {
        GroupStyle::Baseline => None,
        GroupStyle::Chain => Some(DimStyle::Chain),
        GroupStyle::Ordinate => Some(DimStyle::Ordinate),
    };
    with_part(model, before, |_, part| {
        // Each location's distance from its datum: a chained one's value on
        // the sheet is its link, so it is read from the part's table again.
        let mut from_datum = before.clone();
        let all: BTreeSet<String> = selected.iter().map(|s| s.key.clone()).collect();
        restate_chained(part, &mut from_datum, &all);
        let distance = |s: &Selected| {
            from_datum
                .find_dimension(&s.key)
                .map_or(f64::INFINITY, |d| d.value)
        };
        let mut order: Vec<&Selected> = selected.iter().collect();
        if style == GroupStyle::Chain {
            order.sort_by(|a, b| {
                distance(a)
                    .partial_cmp(&distance(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        // Each location's style and, in a chain, the location it is restated
        // from (the one before it): recorded, so a rebuild links the same.
        // Only what changes is edited and reported.
        let mut edit = LayoutEdit::default();
        let mut ids = Vec::new();
        for (n, s) in order.iter().enumerate() {
            let link = (style == GroupStyle::Chain && n > 0).then(|| order[n - 1].key.clone());
            let mut e = before
                .dimension_edits
                .get(&s.key)
                .cloned()
                .unwrap_or_default();
            if e.style == target && e.chain_after == link {
                continue;
            }
            e.style = target;
            e.chain_after = link;
            edit.dimension_edits.push(KeyedDimensionEdit {
                key: s.key.clone(),
                edit: e,
            });
            ids.push(s.id.clone());
        }
        if edit.dimension_edits.is_empty() {
            return Err(refuse(
                "unchanged",
                format!("the locations are already {}", style_word(style)),
            ));
        }
        let mut drawing = before.clone();
        drawing
            .apply_layout_edit(&edit)
            .map_err(|e| refuse("bad_edit", e.to_string()))?;
        // Out of a chain: restated from the datum; in one: linked.
        let released: BTreeSet<String> = edit
            .dimension_edits
            .iter()
            .filter(|k| k.edit.style != Some(DimStyle::Chain))
            .map(|k| k.key.clone())
            .collect();
        apply_chains(part, &mut drawing, &released);
        Ok(DimensionPlan {
            drawing,
            edit,
            done: format!(
                "restyled {} location(s) ({}) as {}",
                ids.len(),
                ids.join(", "),
                style_word(style)
            ),
            dimensions: ids,
        })
    })
}
/// Count or uncount equal features (C13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountMode {
    Count,
    Uncount,
}

/// `count`: state equal features once with their count ("4× R5"): the first
/// dimension named heads the callout, the others are stated by it. A
/// dimension already stated by a count -- a callout the automatic sheet
/// counts ("4× R5"), a head of its own, a member of another head -- is
/// refused (`already_counted`): its count would be printed twice ("2× 4×
/// R5"). It is uncounted first, then every feature counted onto one head.
/// `uncount`: state a counted callout's features one by one again.
pub fn plan_count(
    model: &BRepModel,
    before: &Drawing,
    dims: &[String],
    mode: CountMode,
) -> Result<DimensionPlan, DimensionRefusal> {
    match mode {
        CountMode::Count => plan_count_up(before, dims),
        CountMode::Uncount => plan_uncount(model, before, dims),
    }
}

/// Kinds stated once with their count (the automatic sheet's own rule).
fn countable(kind: &str) -> bool {
    matches!(kind, "radius" | "diameter" | "angle") || super::dimensioning::is_blend_callout(kind)
}

fn plan_count_up(before: &Drawing, dims: &[String]) -> Result<DimensionPlan, DimensionRefusal> {
    if dims.len() < 2 {
        return Err(refuse(
            "too_few",
            "a count states at least two equal features",
        ));
    }
    let mut found: Vec<(usize, &Dimension2d)> = Vec::new();
    for id in dims {
        let (vi, d) = before
            .views
            .iter()
            .enumerate()
            .find_map(|(vi, v)| {
                v.dimensions
                    .iter()
                    .find(|d| d.id == *id || d.key.as_deref() == Some(id.as_str()))
                    .map(|d| (vi, d))
            })
            .ok_or_else(|| {
                refuse(
                    "no_such_dimension",
                    format!("no dimension '{id}' on this sheet"),
                )
            })?;
        if found.iter().any(|(_, f)| f.id == d.id) {
            continue;
        }
        // Off the sheet, it states nothing a count could take over.
        if d.key.as_deref().is_some_and(|k| is_suppressed(before, k)) {
            return Err(refuse(
                "suppressed",
                format!(
                    "{} is suppressed: bring it back first (drawing_restore_dimension)",
                    d.id
                ),
            ));
        }
        found.push((vi, d));
    }
    let Some(&(head_view, head)) = found.first().filter(|_| found.len() >= 2) else {
        return Err(refuse(
            "too_few",
            "a count states at least two different equal features",
        ));
    };
    if !countable(&head.kind) {
        return Err(refuse(
            "not_countable",
            format!(
                "a {} is not counted: only radii, diameters, angles and blends are stated once \
                 for equal features (two equal lengths are two places on the part)",
                head.kind
            ),
        ));
    }
    let head_key = head.key.clone().ok_or_else(|| {
        refuse(
            "not_addressable",
            format!("{} has no persistent identity", head.id),
        )
    })?;
    // A head that counts equal features itself already (the automatic
    // sheet's "4× R5") would print its count twice ("2× 4× R5"): it is
    // uncounted first, then every feature counted onto one head.
    if head.members.len() >= 2 {
        return Err(refuse(
            "already_counted",
            format!(
                "{} ({}) counts {} equal features already: uncount it first \
                 (drawing_count_dimensions, mode uncount), then count them all onto one",
                head.id,
                head.label,
                head.members.len()
            ),
        ));
    }
    let counted_by = counted_members(before);
    if let Some(other) = counted_by.get(&head_key) {
        let by = before
            .find_dimension(other)
            .map_or(other.clone(), |h| h.id.clone());
        return Err(refuse(
            "already_counted",
            format!(
                "{} is counted by {by} already: count onto {by} instead",
                head.id
            ),
        ));
    }
    let mut members: Vec<String> = before
        .dimension_edits
        .get(&head_key)
        .map(|e| e.counted.clone())
        .unwrap_or_default();
    for (vi, d) in found.iter().skip(1) {
        if *vi != head_view {
            return Err(refuse(
                "mixed_views",
                format!(
                    "{} is in another view than {}: a count is stated in one view",
                    d.id, head.id
                ),
            ));
        }
        if d.kind != head.kind || (d.value - head.value).abs() > 0.005 {
            return Err(refuse(
                "not_equal",
                format!(
                    "{} ({}) is not equal to {} ({}): only equal features are counted",
                    d.id, d.label, head.id, head.label
                ),
            ));
        }
        if d.members.len() >= 2 {
            return Err(refuse(
                "already_counted",
                format!("{} is a counted callout already: uncount it first", d.id),
            ));
        }
        let key = d.key.clone().ok_or_else(|| {
            refuse(
                "not_addressable",
                format!("{} has no persistent identity", d.id),
            )
        })?;
        // A member that heads a count of its own, or is counted by another
        // head, would be stated by two counts.
        if before
            .dimension_edits
            .get(&key)
            .is_some_and(|e| !e.counted.is_empty())
        {
            return Err(refuse(
                "already_counted",
                format!(
                    "{} heads a count of its own: count onto it, or uncount it first",
                    d.id
                ),
            ));
        }
        if let Some(other) = counted_by.get(&key).filter(|h| **h != head_key) {
            let by = before
                .find_dimension(other)
                .map_or(other.clone(), |h| h.id.clone());
            return Err(refuse(
                "already_counted",
                format!("{} is counted by {by} already: uncount that first", d.id),
            ));
        }
        if !members.contains(&key) {
            members.push(key);
        }
    }
    let mut head_edit = before
        .dimension_edits
        .get(&head_key)
        .cloned()
        .unwrap_or_default();
    head_edit.counted = members;
    // The count the ink prints: the head and every feature it counts.
    let n = 1 + head_edit.counted.len();
    let edit = LayoutEdit {
        dimension_edits: vec![KeyedDimensionEdit {
            key: head_key,
            edit: head_edit,
        }],
        ..LayoutEdit::default()
    };
    let mut drawing = before.clone();
    drawing
        .apply_layout_edit(&edit)
        .map_err(|e| refuse("bad_edit", e.to_string()))?;
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "counted {} equal features on {} ({}× {})",
            n, head.id, n, head.label
        ),
        dimensions: found.iter().map(|(_, d)| d.id.clone()).collect(),
    })
}

fn plan_uncount(
    model: &BRepModel,
    before: &Drawing,
    dims: &[String],
) -> Result<DimensionPlan, DimensionRefusal> {
    let mut edit = LayoutEdit::default();
    let mut touched = BTreeSet::new();
    let mut ids = Vec::new();
    for id in dims {
        let d = before.find_dimension(id).ok_or_else(|| {
            refuse(
                "no_such_dimension",
                format!("no dimension '{id}' on this sheet"),
            )
        })?;
        let key = d.key.clone().ok_or_else(|| {
            refuse(
                "not_addressable",
                format!("{} has no persistent identity", d.id),
            )
        })?;
        let mut e = before
            .dimension_edits
            .get(&key)
            .cloned()
            .unwrap_or_default();
        if !e.counted.is_empty() {
            e.counted.clear();
        } else if d.members.len() >= 2 {
            e.uncounted = true;
        } else {
            return Err(refuse(
                "not_counted",
                format!(
                    "{} ({}) states one feature: there is no count to undo",
                    d.id, d.label
                ),
            ));
        }
        touched.insert(key.clone());
        ids.push(d.id.clone());
        edit.dimension_edits
            .push(KeyedDimensionEdit { key, edit: e });
    }
    let drawing = with_part(model, before, |m, _| candidate(m, before, &edit, &touched))?;
    Ok(DimensionPlan {
        drawing,
        edit,
        done: format!(
            "uncounted {}: each feature is stated on its own",
            ids.join(", ")
        ),
        dimensions: ids,
    })
}

/// Is the dimension keyed `key` still on its sheet -- not taken off by a
/// signed suppression (`edits`: the sheet's)? The rule a count reads its
/// members by, in the layout's count prefix and here alike.
pub(crate) fn not_suppressed(edits: &super::dimension_edit::DimensionEdits, key: &str) -> bool {
    edits.get(key).is_none_or(|e| e.suppressed.is_none())
}

/// Is the dimension keyed `key` taken off the sheet by a signed suppression?
fn is_suppressed(drawing: &Drawing, key: &str) -> bool {
    !not_suppressed(&drawing.dimension_edits, key)
}

/// Does a head's count state the member keyed `key`? The one rule the ink
/// (the layout's count prefix), the certificate and completeness share: the
/// member is on the sheet and not suppressed -- a suppressed member leaves
/// the count and is a waived omission of its own.
pub(crate) fn counts_member(drawing: &Drawing, key: &str) -> bool {
    on_sheet(drawing, key).is_some() && !is_suppressed(drawing, key)
}

/// The counted members of every explicitly counted head on a sheet
/// (`counted` on the head's edit), by member key -> head key: a suppressed
/// head counts nothing, a suppressed member is counted by none.
pub(crate) fn counted_members(drawing: &Drawing) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (head, e) in &drawing.dimension_edits {
        if e.suppressed.is_some() {
            continue;
        }
        for m in e.counted.iter().filter(|m| !is_suppressed(drawing, m)) {
            out.insert(m.clone(), head.clone());
        }
    }
    out
}

/// How many features a head explicitly counts on `drawing` (itself
/// included), when it counts any: the members its count states
/// ([`counts_member`]) -- the number the ink prints.
pub(crate) fn explicit_count(drawing: &Drawing, head_key: &str) -> Option<usize> {
    let e = drawing.dimension_edits.get(head_key)?;
    if e.counted.is_empty() {
        return None;
    }
    let present = e
        .counted
        .iter()
        .filter(|k| counts_member(drawing, k))
        .count();
    Some(1 + present)
}

/// Would bringing back the suppressed dimension keyed `key` state a feature
/// twice? A head is taken off; while it is off, its members may be counted
/// onto another head (nothing counts them); restored, both would. Refused
/// typed, naming them -- uncount one first.
pub fn restore_conflict(drawing: &Drawing, key: &str) -> Option<DimensionRefusal> {
    let e = drawing.dimension_edits.get(key)?;
    let counted_by = counted_members(drawing);
    let twice: Vec<String> = e
        .counted
        .iter()
        .filter(|m| counted_by.get(*m).is_some_and(|h| h != key))
        .map(|m| {
            drawing
                .find_dimension(m)
                .map_or(m.clone(), |d| d.id.clone())
        })
        .collect();
    (!twice.is_empty()).then(|| {
        refuse(
            "double_count",
            format!(
                "bringing it back would count {} twice: it counts {} and so does another \
                 head now -- uncount one of them first (drawing_count_dimensions, mode uncount)",
                twice.join(", "),
                if twice.len() == 1 { "it" } else { "them" }
            ),
        )
    })
}
