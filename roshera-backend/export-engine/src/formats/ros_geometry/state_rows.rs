//! What a model keeps beside its topology, as the native file holds it: names
//! that last, tolerances and units, datums, labels, tolerance frames, where
//! each solid came from. Every list is in order of what it is keyed by, so one
//! model always gives the same bytes.

use super::attribute_rows::named;
use super::curve_rows::{finite, vec3, xyz};
use super::{refused, Num3};
use geometry_engine::gdt::{Annotation, Datum, DatumReferenceFrame, GdtSidecar};
use geometry_engine::labels::{Label, LabelSidecar};
use geometry_engine::math::{Matrix4, Point2, Tolerance};
use geometry_engine::primitives::allocation::{AllocationCursor, AllocationFacet};
use geometry_engine::primitives::curve::ParameterRange;
use geometry_engine::primitives::datum::{DatumGraph, DatumStore, StoredDatumGraph, StoredDatums};
use geometry_engine::primitives::p_curve::{PCurve, PCurve2dKind};
use geometry_engine::primitives::persistent_id::{PersistentId, PrimitiveKind};
use geometry_engine::primitives::provenance::{
    AssemblyOccurrence, ConstructionGeometry, OperationKind, SolidProvenance,
};
use geometry_engine::primitives::topology_builder::{BRepModel, SketchPlane};
use geometry_engine::units::LengthUnit;
use serde::{Deserialize, Serialize};
use shared_types::ExportError;
use std::collections::HashMap;
use uuid::Uuid;

named!(
    PrimitiveRow = PrimitiveKind {
        Box,
        Sphere,
        Cylinder,
        Cone,
        Torus,
        Plane,
        Other
    }
);

/// Everything beside the topology.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRow {
    /// The next id of each store: ids once used and gone are not used again.
    pub next_ids: AllocationCursor,
    /// Distance, angle.
    pub tolerance: [f64; 2],
    pub unit: LengthUnit,
    pub root_counter: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_space: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub id_divergences: Vec<AllocationFacet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pcurves: Vec<PCurveRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sketch_planes: Vec<(String, SketchPlaneRow)>,
    pub datums: StoredDatums,
    pub datum_graph: StoredDatumGraph,
    pub vertex_names: NamesRow,
    pub edge_names: NamesRow,
    pub face_names: NamesRow,
    pub solid_names: NamesRow,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<(u32, ProvenanceRow)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sketches: Vec<(u32, SketchRow)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<(u32, AssemblyOccurrence)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placements: Vec<(u32, [f64; 16])>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<(AssemblyOccurrence, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<AnnotationRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotation_datums: Vec<Datum>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datum_frames: Vec<(u32, DatumReferenceFrame)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<(String, Label)>,
}

/// The lasting names of one kind of entity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamesRow {
    /// The name of each that has one.
    pub names: Vec<(u32, Uuid)>,
    /// The names that lead to an entity not called that now (it is gone, or
    /// was named again): what they lead to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<(Uuid, u32)>,
    /// The entities whose own name does not lead back to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_found_by_name: Vec<u32>,
}

impl NamesRow {
    fn of(names: &HashMap<u32, PersistentId>, back: &HashMap<PersistentId, u32>) -> Self {
        let uuid = |p: &PersistentId| Uuid::from_u128(p.as_u128());
        let mut row = Self {
            names: names.iter().map(|(&id, p)| (id, uuid(p))).collect(),
            also: back
                .iter()
                .filter(|(p, id)| names.get(id) != Some(p))
                .map(|(p, &id)| (uuid(p), id))
                .collect(),
            not_found_by_name: names
                .iter()
                .filter(|(id, p)| back.get(p) != Some(id))
                .map(|(&id, _)| id)
                .collect(),
        };
        row.names.sort_unstable();
        row.also.sort_unstable();
        row.not_found_by_name.sort_unstable();
        row
    }

    #[allow(clippy::type_complexity)] // the two maps the kernel keeps
    fn to_kernel(
        &self,
    ) -> Result<(HashMap<u32, PersistentId>, HashMap<PersistentId, u32>), ExportError> {
        let pid = |u: &Uuid| PersistentId(u.as_u128());
        let names: HashMap<u32, PersistentId> =
            self.names.iter().map(|(id, u)| (*id, pid(u))).collect();
        let lost: std::collections::HashSet<u32> = self.not_found_by_name.iter().copied().collect();
        let mut back: HashMap<PersistentId, u32> = HashMap::with_capacity(names.len());
        let found = self
            .names
            .iter()
            .filter(|(id, _)| !lost.contains(id))
            .map(|(id, u)| (pid(u), *id));
        for (p, id) in found.chain(self.also.iter().map(|(u, id)| (pid(u), *id))) {
            if back.insert(p, id).is_some() {
                return Err(refused(format!(
                    "the lasting name {} leads to two entities",
                    Uuid::from_u128(p.as_u128())
                )));
            }
        }
        if names.len() != self.names.len() {
            return Err(refused("an entity has two lasting names".to_string()));
        }
        Ok((names, back))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PCurveRow {
    pub face: u32,
    pub kind: PCurveKindRow,
    pub range: [f64; 2],
    pub tolerance: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum PCurveKindRow {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Nurbs {
        degree: u32,
        knots: Vec<f64>,
        control_points: Vec<[f64; 2]>,
        weights: Vec<f64>,
    },
}

impl PCurveRow {
    fn of(p: &PCurve) -> Self {
        let xy = |p: &Point2| [p.x, p.y];
        Self {
            face: p.face,
            kind: match &p.kind {
                PCurve2dKind::Line { start, end } => PCurveKindRow::Line {
                    start: xy(start),
                    end: xy(end),
                },
                PCurve2dKind::Nurbs {
                    degree,
                    knots,
                    control_points,
                    weights,
                } => PCurveKindRow::Nurbs {
                    degree: *degree,
                    knots: knots.clone(),
                    control_points: control_points.iter().map(xy).collect(),
                    weights: weights.clone(),
                },
            },
            range: [p.parameter_range.start, p.parameter_range.end],
            tolerance: p.tolerance,
        }
    }

    fn to_kernel(&self) -> PCurve {
        let point = |[x, y]: [f64; 2]| Point2 { x, y };
        PCurve {
            face: self.face,
            kind: match &self.kind {
                PCurveKindRow::Line { start, end } => PCurve2dKind::Line {
                    start: point(*start),
                    end: point(*end),
                },
                PCurveKindRow::Nurbs {
                    degree,
                    knots,
                    control_points,
                    weights,
                } => PCurve2dKind::Nurbs {
                    degree: *degree,
                    knots: knots.clone(),
                    control_points: control_points.iter().map(|&p| point(p)).collect(),
                    weights: weights.clone(),
                },
            },
            parameter_range: ParameterRange {
                start: self.range[0],
                end: self.range[1],
            },
            tolerance: self.tolerance,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchPlaneRow {
    pub id: String,
    pub position: Num3,
    pub normal: Num3,
    pub u_axis: Num3,
    pub v_axis: Num3,
    pub size: f64,
}

/// Which operation made a solid, and from which.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceRow {
    pub created_by: MadeByRow,
    pub inputs: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MadeByRow {
    Primitive(PrimitiveRow),
    Extrude,
    Revolve,
    Loft,
    NurbsLoft,
    HeightField,
    Sweep,
    Boolean,
    Fillet,
    Chamfer,
    Shell,
    Transform,
    Imported(String),
    Other(String),
}

impl MadeByRow {
    fn of(k: &OperationKind) -> Self {
        match k {
            OperationKind::Primitive(p) => Self::Primitive((*p).into()),
            OperationKind::Extrude => Self::Extrude,
            OperationKind::Revolve => Self::Revolve,
            OperationKind::Loft => Self::Loft,
            OperationKind::NurbsLoft => Self::NurbsLoft,
            OperationKind::HeightField => Self::HeightField,
            OperationKind::Sweep => Self::Sweep,
            OperationKind::Boolean => Self::Boolean,
            OperationKind::Fillet => Self::Fillet,
            OperationKind::Chamfer => Self::Chamfer,
            OperationKind::Shell => Self::Shell,
            OperationKind::Transform => Self::Transform,
            OperationKind::Imported(from) => Self::Imported(from.clone()),
            OperationKind::Other(what) => Self::Other(what.clone()),
        }
    }

    fn to_kernel(&self) -> OperationKind {
        match self {
            Self::Primitive(p) => OperationKind::Primitive((*p).into()),
            Self::Extrude => OperationKind::Extrude,
            Self::Revolve => OperationKind::Revolve,
            Self::Loft => OperationKind::Loft,
            Self::NurbsLoft => OperationKind::NurbsLoft,
            Self::HeightField => OperationKind::HeightField,
            Self::Sweep => OperationKind::Sweep,
            Self::Boolean => OperationKind::Boolean,
            Self::Fillet => OperationKind::Fillet,
            Self::Chamfer => OperationKind::Chamfer,
            Self::Shell => OperationKind::Shell,
            Self::Transform => OperationKind::Transform,
            Self::Imported(from) => OperationKind::Imported(from.clone()),
            Self::Other(what) => OperationKind::Other(what.clone()),
        }
    }
}

/// The sketch a solid was drawn from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SketchRow {
    pub plane_origin: Num3,
    pub profile_points: Vec<Num3>,
    pub revolution_axis: Option<Num3>,
}

/// A tolerance or a frame on a feature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationRow {
    pub feature: PersistentId,
    /// Its own id and the solid that owns it, when it has them.
    pub owned: Option<(String, u32)>,
    pub annotation: Annotation,
}

/// A map's entries in order of their keys, each through `row`.
fn rows<V, R>(map: &HashMap<u32, V>, row: impl Fn(&V) -> R) -> Vec<(u32, R)> {
    let mut out: Vec<(u32, R)> = map.iter().map(|(&id, v)| (id, row(v))).collect();
    out.sort_unstable_by_key(|(id, _)| *id);
    out
}

impl StateRow {
    pub fn of(m: &BRepModel) -> Self {
        let mut sketch_planes: Vec<(String, SketchPlaneRow)> = m
            .sketch_planes
            .iter()
            .map(|kv| {
                let p: &SketchPlane = kv.value();
                let row = SketchPlaneRow {
                    id: p.id.clone(),
                    position: xyz(p.position),
                    normal: xyz(p.normal),
                    u_axis: xyz(p.u_axis),
                    v_axis: xyz(p.v_axis),
                    size: p.size,
                };
                (kv.key().clone(), row)
            })
            .collect();
        sketch_planes.sort_by(|a, b| a.0.cmp(&b.0));
        let mut annotation_datums: Vec<Datum> = m.gdt.datums().cloned().collect();
        annotation_datums.sort_by(|a, b| a.label.cmp(&b.label));
        Self {
            next_ids: m.allocation_cursor(),
            tolerance: [m.tolerance.distance(), m.tolerance.angle()],
            unit: m.document_unit,
            root_counter: m.root_counter,
            id_space: m.allocation_space,
            id_divergences: m.allocation_divergences.clone(),
            pcurves: m.pcurves.iter().map(|(_, p)| PCurveRow::of(p)).collect(),
            sketch_planes,
            datums: m.datums.stored(),
            datum_graph: m.datum_graph.stored(),
            vertex_names: NamesRow::of(&m.vertex_pids, &m.pid_to_vertex),
            edge_names: NamesRow::of(&m.edge_pids, &m.pid_to_edge),
            face_names: NamesRow::of(&m.face_pids, &m.pid_to_face),
            solid_names: NamesRow::of(&m.solid_pids, &m.pid_to_solid),
            provenance: rows(&m.solid_provenance, |p| ProvenanceRow {
                created_by: MadeByRow::of(&p.created_by),
                inputs: p.inputs.clone(),
            }),
            sketches: rows(&m.solid_construction, |c| SketchRow {
                plane_origin: xyz(c.plane_origin),
                profile_points: c.profile_points.iter().map(|&p| xyz(p)).collect(),
                revolution_axis: c.revolution_axis.map(xyz),
            }),
            uses: rows(&m.solid_occurrence, Clone::clone),
            placements: rows(&m.solid_placement, |p| p.m),
            missing: m.missing_occurrences.clone(),
            annotations: annotations(&m.gdt),
            annotation_datums,
            datum_frames: rows(&m.drf, Clone::clone),
            labels: m
                .labels
                .iter()
                .map(|(name, l)| (name.to_string(), l.clone()))
                .collect(),
        }
    }

    /// Put on `m` what the row holds, but for the next ids, which the
    /// topology is put back by.
    pub fn onto(&self, m: &mut BRepModel) -> Result<(), ExportError> {
        let [distance, angle] = self.tolerance;
        if !(distance.is_finite() && distance > 0.0 && angle.is_finite() && angle > 0.0) {
            return Err(refused(format!(
                "a model's tolerance of {distance} mm and {angle} rad"
            )));
        }
        m.tolerance = Tolerance::new(distance, angle);
        m.document_unit = self.unit;
        m.root_counter = self.root_counter;
        m.allocation_space = self.id_space;
        m.allocation_divergences = self.id_divergences.clone();
        for p in &self.pcurves {
            m.pcurves
                .add(p.to_kernel())
                .map_err(|e| refused(format!("a curve on a face: {e}")))?;
        }
        for (name, p) in &self.sketch_planes {
            finite(
                "a sketch plane",
                p.position.iter().chain(&p.normal).chain(&p.u_axis),
            )?;
            finite("a sketch plane", p.v_axis.iter().chain([&p.size]))?;
            let plane = SketchPlane {
                id: p.id.clone(),
                position: vec3(p.position),
                normal: vec3(p.normal),
                u_axis: vec3(p.u_axis),
                v_axis: vec3(p.v_axis),
                size: p.size,
            };
            m.sketch_planes.insert(name.clone(), plane);
        }
        m.datums = DatumStore::from_stored(self.datums.clone());
        m.datum_graph = DatumGraph::from_stored(self.datum_graph.clone());
        (m.vertex_pids, m.pid_to_vertex) = self.vertex_names.to_kernel()?;
        (m.edge_pids, m.pid_to_edge) = self.edge_names.to_kernel()?;
        (m.face_pids, m.pid_to_face) = self.face_names.to_kernel()?;
        (m.solid_pids, m.pid_to_solid) = self.solid_names.to_kernel()?;
        for (id, p) in &self.provenance {
            let made = SolidProvenance {
                created_by: p.created_by.to_kernel(),
                inputs: p.inputs.clone(),
            };
            m.solid_provenance.insert(*id, made);
        }
        for (id, s) in &self.sketches {
            finite("a solid's sketch", s.profile_points.iter().flatten())?;
            finite("a solid's sketch", &s.plane_origin)?;
            finite("a solid's sketch", s.revolution_axis.iter().flatten())?;
            let drawn = ConstructionGeometry {
                plane_origin: vec3(s.plane_origin),
                profile_points: s.profile_points.iter().map(|&p| vec3(p)).collect(),
                revolution_axis: s.revolution_axis.map(vec3),
            };
            m.solid_construction.insert(*id, drawn);
        }
        m.solid_occurrence = self.uses.iter().cloned().collect();
        for (id, p) in &self.placements {
            finite("a solid's placement", p)?;
            m.solid_placement.insert(*id, Matrix4 { m: *p });
        }
        m.missing_occurrences = self.missing.clone();
        m.gdt = self.sidecar()?;
        m.drf = self.datum_frames.iter().cloned().collect();
        let mut labels = LabelSidecar::new();
        for (name, l) in &self.labels {
            labels
                .attach(name, l.clone())
                .map_err(|e| refused(format!("the label '{name}': {e:?}")))?;
        }
        m.labels = labels;
        Ok(())
    }

    fn sidecar(&self) -> Result<GdtSidecar, ExportError> {
        let mut gdt = GdtSidecar::new();
        for a in &self.annotations {
            match &a.owned {
                Some((id, solid)) => {
                    if !gdt.attach_identified(id, *solid, a.feature, a.annotation.clone()) {
                        return Err(refused(format!("two annotations are called '{id}'")));
                    }
                }
                None => {
                    gdt.attach(a.feature, a.annotation.clone());
                }
            }
        }
        for d in &self.annotation_datums {
            gdt.set_datum(d.clone());
        }
        Ok(gdt)
    }
}

fn annotations(gdt: &GdtSidecar) -> Vec<AnnotationRow> {
    gdt.iter()
        .flat_map(|(feature, all)| {
            all.iter()
                .enumerate()
                .map(move |(i, annotation)| AnnotationRow {
                    feature,
                    owned: gdt.annotation_id(feature, i).and_then(|id| {
                        let (home, _) = gdt.identified(id)?;
                        Some((id.to_string(), home.solid))
                    }),
                    annotation: annotation.clone(),
                })
        })
        .collect()
}
