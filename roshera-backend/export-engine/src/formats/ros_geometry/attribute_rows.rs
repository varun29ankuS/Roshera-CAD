//! What hangs on the topology, as the native file holds it: attributes of
//! edges, faces, vertices and solids. A row that says only what its kind says
//! at the start is left out, and what that is stands here, in the format, so a
//! kernel that starts its entities otherwise one day reads an old file right.

use super::curve_rows::{finite, vec3, xyz};
use super::{refused, Num3};
use geometry_engine::math::Matrix4;
use geometry_engine::primitives::edge::{Continuity, EdgeAttributes, ManifoldKind};
use geometry_engine::primitives::face::{FaceAttributes, FaceMaterial, TrimCurve};
use geometry_engine::primitives::solid::{
    Feature, FeatureType, HistoryNode, Material, Solid, SolidAnchor, SolidAttributes, SolidRole,
    StoredBlends,
};
use geometry_engine::primitives::vertex::VertexAttribute;
use serde::{Deserialize, Serialize};
use shared_types::ExportError;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A kernel choice by name in the file, and the way between the two.
macro_rules! named {
    ($row:ident = $kernel:ident { $($name:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $row { $($name),+ }
        impl From<$kernel> for $row {
            fn from(k: $kernel) -> Self {
                match k { $($kernel::$name => Self::$name),+ }
            }
        }
        impl From<$row> for $kernel {
            fn from(r: $row) -> Self {
                match r { $($row::$name => Self::$name),+ }
            }
        }
    };
}
pub(super) use named;

named!(
    ManifoldRow = ManifoldKind {
        Unknown,
        Manifold,
        Boundary,
        NonManifold
    }
);
named!(
    FeatureTypeRow = FeatureType {
        Hole,
        Boss,
        Pocket,
        Rib,
        Slot,
        Chamfer,
        Fillet,
        Thread,
        Pattern,
        Shell,
        Draft,
        Custom,
    }
);

/// How an edge runs on into the next.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ContinuityRow {
    G0,
    G1 { angle: f64 },
    G2 { angle: f64, curvature_ratio: f64 },
    Unknown,
}

impl From<Continuity> for ContinuityRow {
    fn from(c: Continuity) -> Self {
        match c {
            Continuity::G0 => Self::G0,
            Continuity::G1 { angle } => Self::G1 { angle },
            Continuity::G2 {
                angle,
                curvature_ratio,
            } => Self::G2 {
                angle,
                curvature_ratio,
            },
            Continuity::Unknown => Self::Unknown,
        }
    }
}

impl From<ContinuityRow> for Continuity {
    fn from(c: ContinuityRow) -> Self {
        match c {
            ContinuityRow::G0 => Self::G0,
            ContinuityRow::G1 { angle } => Self::G1 { angle },
            ContinuityRow::G2 {
                angle,
                curvature_ratio,
            } => Self::G2 {
                angle,
                curvature_ratio,
            },
            ContinuityRow::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeAttributesRow {
    pub start_continuity: ContinuityRow,
    pub end_continuity: ContinuityRow,
    pub convexity: i8,
    pub sharpness: f32,
    pub weight: f32,
    pub user_data: Option<Vec<u8>>,
    pub dihedral_angle: Option<f64>,
    pub manifold_kind: ManifoldRow,
}

impl EdgeAttributesRow {
    /// What an edge no row is written for has.
    pub const ABSENT: Self = Self {
        start_continuity: ContinuityRow::Unknown,
        end_continuity: ContinuityRow::Unknown,
        convexity: 0,
        sharpness: 0.0,
        weight: 1.0,
        user_data: None,
        dihedral_angle: None,
        manifold_kind: ManifoldRow::Unknown,
    };

    pub fn of(a: &EdgeAttributes) -> Option<Self> {
        let EdgeAttributes {
            start_continuity,
            end_continuity,
            convexity,
            sharpness,
            weight,
            user_data,
            dihedral_angle,
            manifold_kind,
        } = a;
        let row = Self {
            start_continuity: (*start_continuity).into(),
            end_continuity: (*end_continuity).into(),
            convexity: *convexity,
            sharpness: *sharpness,
            weight: *weight,
            user_data: user_data.clone(),
            dihedral_angle: *dihedral_angle,
            manifold_kind: (*manifold_kind).into(),
        };
        (row != Self::ABSENT).then_some(row)
    }

    pub fn to_kernel(&self) -> EdgeAttributes {
        EdgeAttributes {
            start_continuity: self.start_continuity.into(),
            end_continuity: self.end_continuity.into(),
            convexity: self.convexity,
            sharpness: self.sharpness,
            weight: self.weight,
            user_data: self.user_data.clone(),
            dihedral_angle: self.dihedral_angle,
            manifold_kind: self.manifold_kind.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaceAttributesRow {
    pub color: Option<[f32; 4]>,
    pub material: Option<FaceMaterialRow>,
    pub layer: Option<u32>,
    pub selected: bool,
    pub visible: bool,
    pub user_data: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaceMaterialRow {
    pub id: u32,
    pub roughness: f32,
    pub reflectivity: f32,
    pub properties: BTreeMap<String, f64>,
}

impl FaceAttributesRow {
    /// What a face no row is written for has.
    pub const ABSENT: Self = Self {
        color: None,
        material: None,
        layer: None,
        selected: false,
        visible: true,
        user_data: None,
    };

    pub fn of(a: &FaceAttributes) -> Option<Self> {
        let FaceAttributes {
            color,
            material,
            layer,
            selected,
            visible,
            user_data,
        } = a;
        let row = Self {
            color: *color,
            material: material.as_ref().map(|m| FaceMaterialRow {
                id: m.id,
                roughness: m.roughness,
                reflectivity: m.reflectivity,
                properties: in_order(&m.properties),
            }),
            layer: *layer,
            selected: *selected,
            visible: *visible,
            user_data: user_data.clone(),
        };
        (row != Self::ABSENT).then_some(row)
    }

    pub fn to_kernel(&self) -> FaceAttributes {
        FaceAttributes {
            color: self.color,
            material: self.material.as_ref().map(|m| FaceMaterial {
                id: m.id,
                roughness: m.roughness,
                reflectivity: m.reflectivity,
                properties: m.properties.clone().into_iter().collect(),
            }),
            layer: self.layer,
            selected: self.selected,
            visible: self.visible,
            user_data: self.user_data.clone(),
        }
    }
}

fn in_order<V: Clone>(map: &std::collections::HashMap<String, V>) -> BTreeMap<String, V> {
    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// A trimming curve of a face.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrimRow {
    pub curve_3d: Option<u32>,
    pub curve_2d: u32,
    pub t_start: f64,
    pub t_end: f64,
    pub sense: bool,
}

impl TrimRow {
    pub fn of(t: &TrimCurve) -> Self {
        Self {
            curve_3d: t.curve_3d,
            curve_2d: t.curve_2d,
            t_start: t.t_start,
            t_end: t.t_end,
            sense: t.sense,
        }
    }

    pub fn to_kernel(&self) -> TrimCurve {
        TrimCurve {
            curve_3d: self.curve_3d,
            curve_2d: self.curve_2d,
            t_start: self.t_start,
            t_end: self.t_end,
            sense: self.sense,
        }
    }
}

/// Something set on a vertex.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum VertexAttributeRow {
    Color([f32; 4]),
    TextureCoords([f32; 2]),
    Normal(Num3),
    UserData(Vec<u8>),
    MaterialId(u32),
    Selected(bool),
}

impl VertexAttributeRow {
    pub fn of(a: &VertexAttribute) -> Self {
        match a {
            VertexAttribute::Color(c) => Self::Color(*c),
            VertexAttribute::TextureCoords(t) => Self::TextureCoords(*t),
            VertexAttribute::Normal(n) => Self::Normal(xyz(*n)),
            VertexAttribute::UserData(d) => Self::UserData(d.clone()),
            VertexAttribute::MaterialId(m) => Self::MaterialId(*m),
            VertexAttribute::Selected(s) => Self::Selected(*s),
        }
    }

    pub fn to_kernel(&self) -> VertexAttribute {
        match self {
            Self::Color(c) => VertexAttribute::Color(*c),
            Self::TextureCoords(t) => VertexAttribute::TextureCoords(*t),
            Self::Normal(n) => VertexAttribute::Normal(vec3(*n)),
            Self::UserData(d) => VertexAttribute::UserData(d.clone()),
            Self::MaterialId(m) => VertexAttribute::MaterialId(*m),
            Self::Selected(s) => VertexAttribute::Selected(*s),
        }
    }
}

/// What a solid carries besides its shells and its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SolidStateRow {
    pub color: [f32; 4],
    pub material: MaterialRow,
    pub layer: Option<u32>,
    pub visible: bool,
    pub selected: bool,
    pub selectable: bool,
    pub user_data: BTreeMap<String, String>,
    pub role: SolidRole,
    /// The datum it was placed against and where from there, row by row.
    pub anchor_datum: u32,
    pub anchor_transform: [f64; 16],
    pub parent_assembly: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<FeatureRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryRow>,
    #[serde(default, skip_serializing_if = "StoredBlends::is_empty")]
    pub blends: StoredBlends,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRow {
    pub name: String,
    pub density: f64,
    pub youngs_modulus: f64,
    pub poissons_ratio: f64,
    pub thermal_expansion: f64,
    pub properties: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureRow {
    pub id: u32,
    pub feature_type: FeatureTypeRow,
    pub faces: Vec<u32>,
    pub parent: Option<u32>,
    pub parameters: BTreeMap<String, f64>,
    pub suppressed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryRow {
    pub id: u32,
    pub operation: String,
    pub inputs: Vec<u32>,
    pub output: u32,
    pub parameters: BTreeMap<String, serde_json::Value>,
    /// Whether it was before 1970, and how far from it: seconds, nanoseconds.
    pub before_1970: bool,
    pub at: (u64, u32),
}

impl SolidStateRow {
    pub fn of(s: &Solid) -> Self {
        let SolidAttributes {
            color,
            material,
            layer,
            visible,
            selected,
            selectable,
            user_data,
            role,
        } = &s.attributes;
        let SolidAnchor {
            datum_id,
            local_transform,
        } = &s.anchor;
        Self {
            color: *color,
            material: MaterialRow {
                name: material.name.clone(),
                density: material.density,
                youngs_modulus: material.youngs_modulus,
                poissons_ratio: material.poissons_ratio,
                thermal_expansion: material.thermal_expansion,
                properties: in_order(&material.properties),
            },
            layer: *layer,
            visible: *visible,
            selected: *selected,
            selectable: *selectable,
            user_data: in_order(user_data),
            role: *role,
            anchor_datum: *datum_id,
            anchor_transform: local_transform.m,
            parent_assembly: s.parent_assembly,
            features: s
                .stored_features()
                .into_iter()
                .map(|f| FeatureRow {
                    id: f.id,
                    feature_type: f.feature_type.into(),
                    faces: f.faces,
                    parent: f.parent,
                    parameters: in_order(&f.parameters),
                    suppressed: f.suppressed,
                })
                .collect(),
            history: s.get_history().iter().map(HistoryRow::of).collect(),
            blends: s.stored_blends(),
        }
    }

    /// Put on `s` what the row holds.
    pub fn onto(&self, s: &mut Solid) -> Result<(), ExportError> {
        finite("a solid's placement", &self.anchor_transform)?;
        let m = &self.material;
        s.attributes = SolidAttributes {
            color: self.color,
            material: Material {
                name: m.name.clone(),
                density: m.density,
                youngs_modulus: m.youngs_modulus,
                poissons_ratio: m.poissons_ratio,
                thermal_expansion: m.thermal_expansion,
                properties: m.properties.clone().into_iter().collect(),
            },
            layer: self.layer,
            visible: self.visible,
            selected: self.selected,
            selectable: self.selectable,
            user_data: self.user_data.clone().into_iter().collect(),
            role: self.role,
        };
        s.anchor = SolidAnchor {
            datum_id: self.anchor_datum,
            local_transform: Matrix4 {
                m: self.anchor_transform,
            },
        };
        s.parent_assembly = self.parent_assembly;
        let features = self
            .features
            .iter()
            .map(|f| Feature {
                id: f.id,
                feature_type: f.feature_type.into(),
                faces: f.faces.clone(),
                parent: f.parent,
                parameters: f.parameters.clone().into_iter().collect(),
                suppressed: f.suppressed,
            })
            .collect();
        let history = self
            .history
            .iter()
            .map(HistoryRow::to_kernel)
            .collect::<Result<_, _>>()?;
        s.restore_stored(self.blends.clone(), features, history);
        Ok(())
    }
}

impl HistoryRow {
    fn of(h: &HistoryNode) -> Self {
        let (before_1970, away) = match h.timestamp.duration_since(UNIX_EPOCH) {
            Ok(after) => (false, after),
            Err(before) => (true, before.duration()),
        };
        Self {
            id: h.id,
            operation: h.operation.clone(),
            inputs: h.inputs.clone(),
            output: h.output,
            parameters: in_order(&h.parameters),
            before_1970,
            at: (away.as_secs(), away.subsec_nanos()),
        }
    }

    fn to_kernel(&self) -> Result<HistoryNode, ExportError> {
        let (seconds, nanoseconds) = self.at;
        let timestamp: Option<SystemTime> = (nanoseconds < 1_000_000_000)
            .then(|| Duration::new(seconds, nanoseconds))
            .and_then(|away| {
                if self.before_1970 {
                    UNIX_EPOCH.checked_sub(away)
                } else {
                    UNIX_EPOCH.checked_add(away)
                }
            });
        Ok(HistoryNode {
            id: self.id,
            operation: self.operation.clone(),
            inputs: self.inputs.clone(),
            output: self.output,
            parameters: self.parameters.clone().into_iter().collect(),
            timestamp: timestamp
                .ok_or_else(|| refused(format!("a step dated {seconds} seconds from 1970")))?,
        })
    }
}
