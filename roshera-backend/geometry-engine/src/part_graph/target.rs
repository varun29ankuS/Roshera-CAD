//! Target node types (spec §4.2): what one feature of a part is required to
//! be. A node says WHAT it is ([`FeatureKind`]), HOW BIG with what tolerance
//! (`parameters`, each a [`Size`]), WHERE, the way a drawing dimensions it
//! (`placement`: [`PlacementDim`]s from a [`Reference`]), how it RELATES to
//! other nodes ([`Relation`]), its GD&T (`requirements`), and WHY it exists
//! ([`NodeIntent`]).
//!
//! The wire form is JSON. Enums that carry a value are written adjacently
//! tagged (`{"kind": "datum", "value": "A"}`) so a variant wrapping a bare
//! string, number or list round-trips; enums of plain words are written as
//! the word.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::gdt::model::{DimensionalTolerance, FeatureControlFrame};

/// Which kind of graph a target belongs to. The part graph is the first; an
/// assembly, a drawing, a simulation study and a mesh carry the same shape
/// of graph under their own kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphKind {
    Part,
    Assembly,
    Drawing,
    Study,
    Mesh,
}

/// The graph a target event belongs to: its kind and its key. For a part
/// the key is the part key (the model's scope and the solid's persistent
/// id), which survives a restart, a replay and an undo.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GraphRef {
    pub kind: GraphKind,
    pub key: String,
}

/// A target node's id: `T1`, `T2`, ... per part, minted at declaration and
/// never reused. Written as the plain string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub String);

impl NodeId {
    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for NodeId {
    fn from(s: &str) -> Self {
        NodeId(s.to_string())
    }
}

impl From<String> for NodeId {
    fn from(s: String) -> Self {
        NodeId(s)
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The unit a [`Size`] is stated in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LengthOrAngle {
    Millimetre,
    Degree,
}

/// A size with its tolerance. The nominal is `tol.nominal`; it is not
/// stored twice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub tol: DimensionalTolerance,
    pub unit: LengthOrAngle,
}

/// The stock a body starts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyForm {
    /// A block: length, width, height.
    Prismatic,
    /// A turned bar: diameter, length.
    Turned,
    /// A profile extruded to a length (the profile is its own sketch).
    ProfileExtruded,
}

/// The form of a hole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoleForm {
    Simple,
    Counterbore,
    Countersink,
    Tapped,
}

/// How a pattern repeats the node it patterns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PatternLayout {
    /// Equal steps along a direction (`count`, `pitch`).
    Linear { along: PlacementAxis },
    /// Equal angles about an axis (`count`, `angle_pitch`).
    Circular { about: Reference },
}

/// What a target node is: one of the feature families (spec §4.2), each
/// with a fixed set of required sizes ([`required_parameters`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FeatureKind {
    Body {
        form: BodyForm,
    },
    Hole {
        form: HoleForm,
        through: bool,
    },
    Boss,
    Fillet,
    Chamfer,
    Pocket,
    Slot,
    Rib,
    Cut,
    Shell,
    Thread,
    Pattern {
        of: NodeId,
        layout: PatternLayout,
    },
    /// Anything no family covers, declared as such, with the measurable
    /// checks that accept it (the target certificate refuses one without).
    Freeform {
        description: String,
        checks: Vec<String>,
    },
}

/// The sizes a node of `kind` must state, in the order a drawing reads them.
/// A Freeform node states its own checks instead, so it requires none.
pub fn required_parameters(kind: &FeatureKind) -> &'static [&'static str] {
    match kind {
        FeatureKind::Body { form } => match form {
            BodyForm::Prismatic => &["length", "width", "height"],
            BodyForm::Turned => &["diameter", "length"],
            BodyForm::ProfileExtruded => &["length"],
        },
        FeatureKind::Hole { form, through } => match (form, through) {
            (HoleForm::Simple, true) => &["diameter"],
            (HoleForm::Simple, false) => &["diameter", "depth"],
            (HoleForm::Counterbore, true) => {
                &["diameter", "counterbore_diameter", "counterbore_depth"]
            }
            (HoleForm::Counterbore, false) => &[
                "diameter",
                "depth",
                "counterbore_diameter",
                "counterbore_depth",
            ],
            (HoleForm::Countersink, true) => {
                &["diameter", "countersink_diameter", "countersink_angle"]
            }
            (HoleForm::Countersink, false) => &[
                "diameter",
                "depth",
                "countersink_diameter",
                "countersink_angle",
            ],
            (HoleForm::Tapped, true) => &["diameter", "pitch"],
            (HoleForm::Tapped, false) => &["diameter", "pitch", "depth"],
        },
        FeatureKind::Boss => &["diameter", "height"],
        FeatureKind::Fillet => &["radius"],
        FeatureKind::Chamfer => &["distance"],
        FeatureKind::Pocket => &["depth", "corner_radius"],
        FeatureKind::Slot => &["width", "length", "depth"],
        FeatureKind::Rib => &["thickness", "height"],
        FeatureKind::Cut => &["depth"],
        FeatureKind::Shell => &["thickness"],
        FeatureKind::Thread => &["diameter", "pitch", "length"],
        FeatureKind::Pattern { layout, .. } => match layout {
            PatternLayout::Linear { .. } => &["count", "pitch"],
            PatternLayout::Circular { .. } => &["count", "angle_pitch"],
        },
        FeatureKind::Freeform { .. } => &[],
    }
}

/// A named face of a node, by the role it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum FaceRole {
    Top,
    Bottom,
    /// A side face of a body, numbered as the drawing numbers them.
    Side(u8),
    Wall,
    Floor,
    Rim,
    Axis,
}

/// What a placement dimension is measured from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Reference {
    /// The part frame.
    Frame,
    /// A datum, by its drawing label.
    Datum(String),
    /// A named face of another node.
    NodeFace { node: NodeId, role: FaceRole },
}

/// The direction a placement dimension is measured along.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PlacementAxis {
    X,
    Y,
    Z,
    /// Polar: the distance from the reference axis.
    Radius,
    /// Polar: the angle about the reference axis.
    Angle,
    /// Along a named direction (a bolt circle, a slot's centreline).
    Along(String),
}

/// One positional dimension, as a drawing writes it: a value with its
/// tolerance, measured from a reference along an axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacementDim {
    pub reference: Reference,
    pub axis: PlacementAxis,
    pub value: Size,
}

/// Which edges of a node an edge feature (a fillet, a chamfer) takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum EdgeSelector {
    /// Every edge of the node.
    All,
    /// The edges parallel to an axis (`ParallelTo(Z)`: a block's vertical edges).
    ParallelTo(PlacementAxis),
    /// The edges bounding one face.
    OfFace(FaceRole),
    /// The edges where two faces meet.
    Between { a: FaceRole, b: FaceRole },
}

/// How a node relates to another node or reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Relation {
    /// Sits on a named face of another node (a hole on a block's top).
    OnFace {
        node: NodeId,
        role: FaceRole,
    },
    Concentric(NodeId),
    Coaxial(NodeId),
    Parallel(NodeId),
    Perpendicular(NodeId),
    SymmetricAbout(Reference),
    EqualTo(NodeId),
    /// The edges a fillet or chamfer takes, of another node.
    Edges {
        of: NodeId,
        selector: EdgeSelector,
    },
}

/// Where a node's requirement came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum IntentSource {
    /// Read from a drawing: the sheet and the callout.
    DrawingCallout { sheet: String, callout: String },
    /// The designer's (or agent's) own reasoning, in `text`.
    DesignRationale,
    /// An engineering-judgement policy rule, by id.
    PolicyRule(String),
    /// A person said so.
    HumanInstruction,
}

/// Why a node exists, and where that came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIntent {
    pub text: String,
    pub source: IntentSource,
}

/// One target node (spec §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetNode {
    pub id: NodeId,
    /// A short human name ("Bolt hole pattern").
    pub name: String,
    pub kind: FeatureKind,
    /// Every required size, by name ([`required_parameters`]).
    pub parameters: BTreeMap<String, Size>,
    pub placement: Vec<PlacementDim>,
    pub relations: Vec<Relation>,
    /// GD&T on this node.
    pub requirements: Vec<FeatureControlFrame>,
    pub intent: NodeIntent,
}

/// One acceptance check, measured: the nominal, the value measured from the
/// geometry (none when it could not be), whether it is within tolerance,
/// and how it was measured, in words. `lower` and `upper` are the limits it
/// is judged against -- the band a person sees a deviation miss -- absent
/// when the tolerance does not resolve (a fit class outside the tables).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckResult {
    pub check: String,
    pub nominal: f64,
    pub measured: Option<f64>,
    pub within: bool,
    pub how: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<f64>,
}

/// Where a node stands (spec §4.2 `status`, D3, D5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum NodeStatus {
    /// Not built yet.
    Planned,
    /// Every node it depends on is Verified (or Waived).
    Ready,
    /// Tagged calls are building it; not yet completed.
    Building,
    /// Realised, not yet measured.
    Built,
    /// Every acceptance check measured within tolerance.
    Verified,
    /// Built, and at least one check is out of tolerance.
    Deviates(Vec<CheckResult>),
    /// Not found where the target places it, or its operation failed.
    Failed(String),
    /// Waived by a person, with the reason.
    Waived { by: String, reason: String },
    /// The geometry could not be matched to the node unambiguously.
    Unconfirmed(String),
    /// No measurement exists for this node yet; never shown as a tick.
    NotMeasured(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdt::model::DimensionalTolerance;

    fn mm(nominal: f64, tol: f64) -> Size {
        Size {
            tol: DimensionalTolerance::symmetric(nominal, tol),
            unit: LengthOrAngle::Millimetre,
        }
    }

    fn drilled_hole() -> TargetNode {
        TargetNode {
            id: NodeId::from("T2"),
            name: "Bolt hole".to_string(),
            kind: FeatureKind::Hole {
                form: HoleForm::Simple,
                through: true,
            },
            parameters: [("diameter".to_string(), mm(8.0, 0.05))]
                .into_iter()
                .collect(),
            placement: vec![
                PlacementDim {
                    reference: Reference::Datum("A".to_string()),
                    axis: PlacementAxis::X,
                    value: mm(15.0, 0.1),
                },
                PlacementDim {
                    reference: Reference::Datum("B".to_string()),
                    axis: PlacementAxis::Y,
                    value: mm(20.0, 0.1),
                },
            ],
            relations: vec![Relation::OnFace {
                node: NodeId::from("T1"),
                role: FaceRole::Top,
            }],
            requirements: Vec::new(),
            intent: NodeIntent {
                text: "clearance for an M8 bolt".to_string(),
                source: IntentSource::DrawingCallout {
                    sheet: "1".to_string(),
                    callout: "C4".to_string(),
                },
            },
        }
    }

    fn round_trip<T>(value: &T) -> T
    where
        T: Serialize + serde::de::DeserializeOwned,
    {
        let json = serde_json::to_string(value).expect("serializes");
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("{json} must read back: {e}"))
    }

    #[test]
    fn a_target_node_round_trips_through_json() {
        let node = drilled_hole();
        assert_eq!(round_trip(&node), node);
        // The id is written as the plain string a drawing reader sees.
        let json = serde_json::to_value(&node).expect("serializes");
        assert_eq!(json["id"], serde_json::json!("T2"));
    }

    #[test]
    fn required_parameters_names_the_hole_diameter() {
        assert_eq!(
            required_parameters(&FeatureKind::Hole {
                form: HoleForm::Simple,
                through: true
            }),
            ["diameter"]
        );
        assert_eq!(
            required_parameters(&FeatureKind::Hole {
                form: HoleForm::Simple,
                through: false
            }),
            ["diameter", "depth"]
        );
        assert_eq!(
            required_parameters(&FeatureKind::Body {
                form: BodyForm::Prismatic
            }),
            ["length", "width", "height"]
        );
        assert_eq!(
            required_parameters(&FeatureKind::Body {
                form: BodyForm::Turned
            }),
            ["diameter", "length"]
        );
        assert_eq!(
            required_parameters(&FeatureKind::Boss),
            ["diameter", "height"]
        );
        assert_eq!(required_parameters(&FeatureKind::Fillet), ["radius"]);
    }

    /// Every enum variant that carries data survives JSON: an internally
    /// tagged enum cannot write a variant that wraps a bare string or list,
    /// so a single Hole round trip would not prove the schema readable.
    #[test]
    fn every_variant_round_trips_through_json() {
        let t1 = NodeId::from("T1");
        let references = vec![
            Reference::Frame,
            Reference::Datum("A".to_string()),
            Reference::NodeFace {
                node: t1.clone(),
                role: FaceRole::Side(3),
            },
        ];
        for r in &references {
            assert_eq!(&round_trip(r), r);
        }
        let axes = vec![
            PlacementAxis::X,
            PlacementAxis::Y,
            PlacementAxis::Z,
            PlacementAxis::Radius,
            PlacementAxis::Angle,
            PlacementAxis::Along("bolt circle".to_string()),
        ];
        for a in &axes {
            assert_eq!(&round_trip(a), a);
        }
        let roles = vec![
            FaceRole::Top,
            FaceRole::Bottom,
            FaceRole::Side(2),
            FaceRole::Wall,
            FaceRole::Floor,
            FaceRole::Rim,
            FaceRole::Axis,
        ];
        for r in &roles {
            assert_eq!(&round_trip(r), r);
        }
        let relations = vec![
            Relation::OnFace {
                node: t1.clone(),
                role: FaceRole::Top,
            },
            Relation::Concentric(t1.clone()),
            Relation::Coaxial(t1.clone()),
            Relation::Parallel(t1.clone()),
            Relation::Perpendicular(t1.clone()),
            Relation::SymmetricAbout(Reference::Datum("C".to_string())),
            Relation::EqualTo(t1.clone()),
            Relation::Edges {
                of: t1.clone(),
                selector: EdgeSelector::ParallelTo(PlacementAxis::Z),
            },
            Relation::Edges {
                of: t1.clone(),
                selector: EdgeSelector::Between {
                    a: FaceRole::Top,
                    b: FaceRole::Side(1),
                },
            },
            Relation::Edges {
                of: t1.clone(),
                selector: EdgeSelector::OfFace(FaceRole::Top),
            },
            Relation::Edges {
                of: t1.clone(),
                selector: EdgeSelector::All,
            },
        ];
        for r in &relations {
            assert_eq!(&round_trip(r), r);
        }
        let kinds = vec![
            FeatureKind::Body {
                form: BodyForm::ProfileExtruded,
            },
            FeatureKind::Hole {
                form: HoleForm::Counterbore,
                through: false,
            },
            FeatureKind::Boss,
            FeatureKind::Fillet,
            FeatureKind::Chamfer,
            FeatureKind::Pocket,
            FeatureKind::Slot,
            FeatureKind::Rib,
            FeatureKind::Cut,
            FeatureKind::Shell,
            FeatureKind::Thread,
            FeatureKind::Pattern {
                of: t1.clone(),
                layout: PatternLayout::Linear {
                    along: PlacementAxis::X,
                },
            },
            FeatureKind::Pattern {
                of: t1.clone(),
                layout: PatternLayout::Circular {
                    about: Reference::Datum("C".to_string()),
                },
            },
            FeatureKind::Freeform {
                description: "a cam lobe".to_string(),
                checks: vec!["lift 4 mm".to_string()],
            },
        ];
        for k in &kinds {
            assert_eq!(&round_trip(k), k);
        }
        let sources = vec![
            IntentSource::DrawingCallout {
                sheet: "2".to_string(),
                callout: "7".to_string(),
            },
            IntentSource::DesignRationale,
            IntentSource::PolicyRule("cnc.min_wall".to_string()),
            IntentSource::HumanInstruction,
        ];
        for s in &sources {
            assert_eq!(&round_trip(s), s);
        }
        let check = CheckResult {
            check: "diameter".to_string(),
            nominal: 8.0,
            measured: Some(8.2),
            within: false,
            how: "the wall cylinder's radius, doubled".to_string(),
            lower: Some(7.95),
            upper: Some(8.05),
        };
        let statuses = vec![
            NodeStatus::Planned,
            NodeStatus::Ready,
            NodeStatus::Building,
            NodeStatus::Built,
            NodeStatus::Verified,
            NodeStatus::Deviates(vec![check.clone()]),
            NodeStatus::Failed("not found".to_string()),
            NodeStatus::Waived {
                by: "varun".to_string(),
                reason: "cosmetic".to_string(),
            },
            NodeStatus::Unconfirmed("two candidates".to_string()),
            NodeStatus::NotMeasured("no recogniser".to_string()),
        ];
        for s in &statuses {
            assert_eq!(&round_trip(s), s);
        }
        let angle = Size {
            tol: DimensionalTolerance::symmetric(90.0, 0.5),
            unit: LengthOrAngle::Degree,
        };
        assert_eq!(round_trip(&angle), angle);
    }

    /// The graph a target belongs to is named by its kind and key; the kind
    /// is written in snake case, the key verbatim.
    #[test]
    fn a_graph_ref_names_its_kind_in_snake_case() {
        let graph = GraphRef {
            kind: GraphKind::Part,
            key: "doc:main/pid:00ff".to_string(),
        };
        let json = serde_json::to_value(&graph).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({"kind": "part", "key": "doc:main/pid:00ff"})
        );
        assert_eq!(round_trip(&graph), graph);
        for kind in [
            GraphKind::Part,
            GraphKind::Assembly,
            GraphKind::Drawing,
            GraphKind::Study,
            GraphKind::Mesh,
        ] {
            assert_eq!(round_trip(&kind), kind);
        }
        // Ordered by kind, then key: a map of graphs is deterministic.
        let later_key = GraphRef {
            kind: GraphKind::Part,
            key: "z".to_string(),
        };
        let later_kind = GraphRef {
            kind: GraphKind::Assembly,
            key: "a".to_string(),
        };
        assert!(graph < later_key);
        assert!(later_key < later_kind);
    }
}
