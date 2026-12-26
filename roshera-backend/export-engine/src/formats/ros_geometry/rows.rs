//! The topology as the native file holds it, and the whole of a GEOM chunk.

use super::attribute_rows::{
    EdgeAttributesRow, FaceAttributesRow, SolidStateRow, TrimRow, VertexAttributeRow,
};
use super::curve_rows::CurveRow;
use super::state_rows::StateRow;
use super::surface_rows::SurfaceRow;
use super::Num3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The tolerance of an edge or a face no tolerance is written for, in mm.
pub const TOLERANCE_ABSENT: f64 = 1e-6;
/// The parametric box of a face no box is written for.
pub const UV_BOUNDS_ABSENT: [f64; 4] = [0.0, 1.0, 0.0, 1.0];

/// A whole model. Every entity goes by its id, written as
/// [`super::super::ros_snapshot`]'s `id_to_uuid` does, and stands in order of
/// it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRows {
    pub vertices: Vec<(Uuid, VertexRow)>,
    pub curves: Vec<(Uuid, CurveRow)>,
    pub edges: Vec<(Uuid, EdgeRow)>,
    pub loops: Vec<(Uuid, LoopRow)>,
    pub faces: Vec<(Uuid, FaceRow)>,
    pub surfaces: Vec<(Uuid, SurfaceRow)>,
    pub shells: Vec<(Uuid, ShellRow)>,
    pub solids: Vec<(Uuid, SolidRow)>,
    pub metadata: MetadataRow,
    /// Everything beside the topology.
    pub state: StateRow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VertexRow {
    pub position: Num3,
    pub tolerance: f64,
    /// Its place on a surface. Absent: none (both not a number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<[f64; 2]>,
    /// The kernel's `VertexFlags`. Absent: 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Vec<VertexAttributeRow>>,
    /// A new vertex placed on this one stays another. Absent: becomes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apart: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeRow {
    pub start_vertex: Uuid,
    pub end_vertex: Uuid,
    pub curve: Uuid,
    pub orientation: bool,
    pub range: [f64; 2],
    /// Absent: [`TOLERANCE_ABSENT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// Absent: [`EdgeAttributesRow::ABSENT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<EdgeAttributesRow>,
    /// Its curves on the faces beside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pcurves: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopRow {
    pub edges: Vec<Uuid>,
    pub orientations: Vec<bool>,
    pub is_outer: bool,
    /// Neither outer nor inner: nobody has decided.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undecided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaceRow {
    pub surface: Uuid,
    pub outer_loop: Uuid,
    pub inner_loops: Vec<Uuid>,
    pub orientation: bool,
    /// A point inside it, where the kernel recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interior: Option<Num3>,
    /// Absent: [`TOLERANCE_ABSENT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// Its parametric box. Absent: [`UV_BOUNDS_ABSENT`], measured by nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv_bounds: Option<UvBoundsRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trims: Vec<TrimRow>,
    /// Absent: [`FaceAttributesRow::ABSENT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attributes: Option<FaceAttributesRow>,
    /// The face across each edge, where the kernel recorded it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjacent: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UvBoundsRow {
    pub is: [f64; 4],
    pub measured: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellRow {
    pub faces: Vec<Uuid>,
    pub is_closed: bool,
    pub shell_type: ShellTypeRow,
    /// An `Open` shell of the kernel's third kind.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_manifold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_solid: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShellTypeRow {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SolidRow {
    /// The outer shell, then the hollows.
    pub shells: Vec<Uuid>,
    /// Its name, under the key files have always had it.
    pub feature_type: Option<String>,
    /// The bodies beside the first.
    pub peer_shells: Vec<Uuid>,
    pub state: SolidStateRow,
}

/// What a reader of old files looks for. The file's own dates are in META:
/// here they are 0, so one model always gives the same bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataRow {
    pub created_at: u64,
    pub modified_at: u64,
    /// What the numbers are in, whatever unit the document shows.
    pub units: String,
    pub tolerance: f64,
    pub properties: BTreeMap<String, serde_json::Value>,
}
