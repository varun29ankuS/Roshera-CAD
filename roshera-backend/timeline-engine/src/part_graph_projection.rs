//! The part graph's TARGET layer as a projection of the event log (vault
//! spec `2026-12-07-part-graph-design.md` §4.1, §5): events are the only
//! stored truth, and the target of every graph is recomputed from them.
//!
//! | Event | `params` |
//! |---|---|
//! | `target.declare` | `{graph: GraphRef, nodes: [TargetNode], datums: [String]}` |
//! | `target.amend` | `{graph, node: TargetNode, reason: String}` -- whole-node replacement; adds the node when new |
//! | `node.complete` | `{graph, node: NodeId}` |
//!
//! A geometry event tagged with a node (`facets["roshera.node"] = {graph,
//! node}`) is collected under that node.
//!
//! These kinds carry no geometry: replay applies them as no-ops, they are
//! never a chapter of the timeline, never a feature verdict, never a size to
//! edit ([`is_part_graph_kind`]). Undo and truncate work by construction: a
//! projection over the applied history no longer sees an undone declare.

use std::collections::{BTreeMap, BTreeSet};

use geometry_engine::part_graph::{GraphRef, NodeId, TargetNode};
use serde::Deserialize;

use crate::types::{EventId, Operation, TimelineEvent};

/// Declares target nodes (and datums) of a graph.
pub const TARGET_DECLARE: &str = "target.declare";
/// Replaces (or adds) one target node, with the reason.
pub const TARGET_AMEND: &str = "target.amend";
/// Ends the build of a node: its geometry is now measured against it.
pub const NODE_COMPLETE: &str = "node.complete";
/// The facet a geometry event carries when it was made for a target node.
pub const NODE_FACET: &str = "roshera.node";

/// The kinds of the part-graph layer: every `target.*` kind and
/// `node.complete`. They carry no geometry, so replay applies them as
/// no-ops; they are never a chapter, a feature verdict, a stale record or a
/// size to edit.
pub fn is_part_graph_kind(kind: &str) -> bool {
    kind.starts_with("target.") || kind == NODE_COMPLETE
}

/// The target of one graph, as its events project it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TargetSet {
    /// Every node, latest amendment applied.
    pub nodes: BTreeMap<NodeId, TargetNode>,
    /// Every declared datum label.
    pub datums: BTreeSet<String>,
    /// `(node, reason, event)` of every amendment, in history order.
    pub amendments: Vec<(NodeId, String, EventId)>,
    /// The nodes a `node.complete` ended.
    pub completed: BTreeSet<NodeId>,
    /// The events made for each node (tagged with it), in history order.
    pub tagged: BTreeMap<NodeId, Vec<EventId>>,
}

#[derive(Deserialize)]
struct Declare {
    graph: GraphRef,
    nodes: Vec<TargetNode>,
    #[serde(default)]
    datums: Vec<String>,
}

#[derive(Deserialize)]
struct Amend {
    graph: GraphRef,
    node: TargetNode,
    reason: String,
}

#[derive(Deserialize)]
struct Complete {
    graph: GraphRef,
    node: NodeId,
}

#[derive(Deserialize)]
struct NodeTag {
    graph: GraphRef,
    node: NodeId,
}

/// Project every graph's target from `events` (any order; read in sequence
/// order). A graph with no `target.declare` has no entry.
///
/// * A declare adds its datums and every node it names that the graph does
///   not have yet. A node already declared is NOT replaced by a second
///   declare: a change to a node is an amendment, with its reason.
/// * An amend replaces its node whole (or adds it) and records the reason.
/// * A `node.complete` of a declared node marks it complete.
/// * An event tagged for a declared node is collected under it.
///
/// A malformed part-graph event (one no route writes) or a completion / tag
/// naming an undeclared node changes nothing and is logged.
pub fn project_targets(events: &[TimelineEvent]) -> BTreeMap<GraphRef, TargetSet> {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    let mut out: BTreeMap<GraphRef, TargetSet> = BTreeMap::new();

    for event in ordered {
        let Operation::Generic {
            command_type,
            parameters,
        } = &event.operation
        else {
            continue;
        };
        let params = parameters.get("params").unwrap_or(parameters);
        let ignored = |why: &str| {
            tracing::warn!(
                target: "timeline.part_graph",
                sequence = event.sequence_number,
                kind = %command_type,
                why,
                "part-graph event left out of the target"
            );
        };
        match command_type.as_str() {
            TARGET_DECLARE => {
                match Declare::deserialize(params) {
                    Ok(d) => {
                        let set = out.entry(d.graph).or_default();
                        set.datums.extend(d.datums);
                        for node in d.nodes {
                            if set.nodes.contains_key(&node.id) {
                                ignored("a declared node is changed by an amendment, not a second declare");
                                continue;
                            }
                            set.nodes.insert(node.id.clone(), node);
                        }
                    }
                    Err(_) => ignored("malformed target.declare"),
                }
            }
            TARGET_AMEND => match Amend::deserialize(params) {
                Ok(a) => match out.get_mut(&a.graph) {
                    Some(set) => {
                        set.amendments.push((a.node.id.clone(), a.reason, event.id));
                        set.nodes.insert(a.node.id.clone(), a.node);
                    }
                    None => ignored("an amendment of a graph with no declared target"),
                },
                Err(_) => ignored("malformed target.amend"),
            },
            NODE_COMPLETE => match Complete::deserialize(params) {
                Ok(c) => match out.get_mut(&c.graph) {
                    Some(set) if set.nodes.contains_key(&c.node) => {
                        set.completed.insert(c.node);
                    }
                    _ => ignored("a completion of a node the target does not declare"),
                },
                Err(_) => ignored("malformed node.complete"),
            },
            kind if is_part_graph_kind(kind) => {}
            _ => {
                let Some(tag) = parameters.get("facets").and_then(|f| f.get(NODE_FACET)) else {
                    continue;
                };
                match NodeTag::deserialize(tag) {
                    Ok(t) => match out.get_mut(&t.graph) {
                        Some(set) if set.nodes.contains_key(&t.node) => {
                            set.tagged.entry(t.node).or_default().push(event.id);
                        }
                        _ => ignored("a tag naming a node the target does not declare"),
                    },
                    Err(_) => ignored("malformed roshera.node facet"),
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        Author, EventMetadata, Operation, OperationInputs, OperationOutputs, TimelineEvent,
    };
    use geometry_engine::gdt::model::DimensionalTolerance;
    use geometry_engine::operations::recorder::RecordedOperation;
    use geometry_engine::part_graph::{
        BodyForm, FaceRole, FeatureKind, GraphKind, HoleForm, IntentSource, LengthOrAngle,
        NodeIntent, PlacementAxis, PlacementDim, Reference, Relation, Size,
    };
    use serde_json::json;

    const PART: &str = "doc:main/pid:000000000000000000000000000000aa";

    fn graph() -> GraphRef {
        GraphRef {
            kind: GraphKind::Part,
            key: PART.to_string(),
        }
    }

    fn mm(nominal: f64, tol: f64) -> Size {
        Size {
            tol: DimensionalTolerance::symmetric(nominal, tol),
            unit: LengthOrAngle::Millimetre,
        }
    }

    fn plate() -> TargetNode {
        TargetNode {
            id: NodeId::from("T1"),
            name: "Base plate".to_string(),
            kind: FeatureKind::Body {
                form: BodyForm::Prismatic,
            },
            parameters: [
                ("length".to_string(), mm(60.0, 0.1)),
                ("width".to_string(), mm(40.0, 0.1)),
                ("height".to_string(), mm(10.0, 0.1)),
            ]
            .into_iter()
            .collect(),
            placement: Vec::new(),
            relations: Vec::new(),
            requirements: Vec::new(),
            intent: NodeIntent {
                text: "the stock".to_string(),
                source: IntentSource::DesignRationale,
            },
        }
    }

    fn hole(diameter: f64) -> TargetNode {
        TargetNode {
            id: NodeId::from("T2"),
            name: "Bolt hole".to_string(),
            kind: FeatureKind::Hole {
                form: HoleForm::Simple,
                through: true,
            },
            parameters: [("diameter".to_string(), mm(diameter, 0.05))]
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
                text: "clearance for M8".to_string(),
                source: IntentSource::HumanInstruction,
            },
        }
    }

    /// An event exactly as the recorder bridge writes it.
    fn event(seq: u64, record: RecordedOperation) -> TimelineEvent {
        TimelineEvent {
            id: EventId::new(),
            sequence_number: seq,
            timestamp: chrono::Utc::now(),
            author: Author::System,
            operation: crate::recorder_bridge::to_timeline_operation(&record),
            inputs: OperationInputs::default(),
            outputs: OperationOutputs::default(),
            metadata: EventMetadata::default(),
        }
    }

    fn declare(seq: u64, nodes: Vec<TargetNode>) -> TimelineEvent {
        event(
            seq,
            RecordedOperation::new(TARGET_DECLARE).with_parameters(json!({
                "graph": graph(),
                "nodes": nodes,
                "datums": ["A", "B"],
            })),
        )
    }

    fn amend(seq: u64, node: TargetNode, reason: &str) -> TimelineEvent {
        event(
            seq,
            RecordedOperation::new(TARGET_AMEND).with_parameters(json!({
                "graph": graph(),
                "node": node,
                "reason": reason,
            })),
        )
    }

    fn complete(seq: u64, node: &str) -> TimelineEvent {
        event(
            seq,
            RecordedOperation::new(NODE_COMPLETE).with_parameters(json!({
                "graph": graph(),
                "node": node,
            })),
        )
    }

    /// A box as the kernel records it: centred, 60 x 40 x 10.
    fn box_record() -> RecordedOperation {
        RecordedOperation::new("create_box_3d").with_parameters(json!({
            "Create3D": {
                "primitive_type": "box",
                "parameters": { "width": 60.0, "height": 10.0, "depth": 40.0 },
                "timestamp": 0
            }
        }))
    }

    fn box_event(seq: u64) -> TimelineEvent {
        let mut e = event(seq, box_record());
        if let Operation::Generic { parameters, .. } = &mut e.operation {
            parameters["outputs"] = json!(["solid:0"]);
        }
        e
    }

    fn tagged_box(seq: u64, node: &str) -> TimelineEvent {
        let mut record = box_record();
        record
            .facets
            .set_raw(NODE_FACET, json!({ "graph": graph(), "node": node }));
        let mut e = event(seq, record);
        if let Operation::Generic { parameters, .. } = &mut e.operation {
            parameters["outputs"] = json!(["solid:0"]);
        }
        e
    }

    fn the_set(events: &[TimelineEvent]) -> TargetSet {
        project_targets(events)
            .remove(&graph())
            .unwrap_or_else(|| panic!("the part's target must project from {events:?}"))
    }

    #[test]
    fn declare_then_amend_projects_the_amended_node() {
        let events = vec![
            declare(1, vec![plate(), hole(8.0)]),
            amend(2, hole(10.0), "an M10 bolt now"),
        ];
        let set = the_set(&events);
        assert_eq!(set.nodes.len(), 2);
        assert_eq!(set.nodes.get(&NodeId::from("T2")), Some(&hole(10.0)));
        assert_eq!(
            set.datums,
            ["A", "B"].iter().map(|s| s.to_string()).collect()
        );
        assert_eq!(set.amendments.len(), 1);
        let (node, reason, by) = &set.amendments[0];
        assert_eq!(node, &NodeId::from("T2"));
        assert_eq!(reason, "an M10 bolt now");
        assert_eq!(by, &events[1].id);
        // An amend naming a node the target does not have adds it.
        let mut boss = hole(6.0);
        boss.id = NodeId::from("T3");
        let events = vec![declare(1, vec![plate()]), amend(2, boss.clone(), "a third")];
        assert_eq!(the_set(&events).nodes.get(&NodeId::from("T3")), Some(&boss));
    }

    #[test]
    fn node_complete_marks_completion() {
        let events = vec![declare(1, vec![plate(), hole(8.0)]), complete(2, "T1")];
        let set = the_set(&events);
        assert_eq!(
            set.completed,
            [NodeId::from("T1")].into_iter().collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn tagged_events_are_collected_per_node() {
        let events = vec![
            declare(1, vec![plate(), hole(8.0)]),
            tagged_box(2, "T1"),
            box_event(3),
            tagged_box(4, "T1"),
        ];
        let set = the_set(&events);
        assert_eq!(
            set.tagged.get(&NodeId::from("T1")),
            Some(&vec![events[1].id, events[3].id])
        );
        assert_eq!(set.tagged.len(), 1, "the untagged box is no node's");
    }

    #[test]
    fn undo_of_a_declare_removes_the_node() {
        let mut events = vec![declare(1, vec![plate()]), declare(2, vec![hole(8.0)])];
        assert!(the_set(&events).nodes.contains_key(&NodeId::from("T2")));
        // Undo: the applied history no longer holds the second declare.
        events.truncate(1);
        let set = the_set(&events);
        assert!(!set.nodes.contains_key(&NodeId::from("T2")));
        assert!(set.nodes.contains_key(&NodeId::from("T1")));
        // With no declare at all, the part has no target.
        assert!(project_targets(&[]).is_empty());
    }

    /// A node is declared once; a second declare of the same id does not
    /// replace it (a change is an amend, with a reason).
    #[test]
    fn a_second_declare_of_an_id_does_not_replace_it() {
        let events = vec![declare(1, vec![hole(8.0)]), declare(2, vec![hole(12.0)])];
        assert_eq!(
            the_set(&events).nodes.get(&NodeId::from("T2")),
            Some(&hole(8.0))
        );
    }

    #[test]
    fn target_events_are_not_chapters() {
        let events = vec![
            box_event(1),
            declare(2, vec![plate(), hole(8.0)]),
            amend(3, hole(9.0), "bigger"),
            complete(4, "T1"),
        ];
        let rows = crate::chapters::chapters(&events);
        for c in &rows {
            for seq in &c.events {
                assert!(
                    *seq == 1,
                    "a target event became part of a chapter: {c:?} of {rows:?}"
                );
            }
        }
        assert_eq!(rows.len(), 1, "only the box is a feature: {rows:?}");
    }

    #[test]
    fn replay_counts_target_events_as_applied_not_skipped() {
        let events = vec![
            box_event(1),
            declare(2, vec![plate()]),
            amend(3, plate(), "same"),
            complete(4, "T1"),
        ];
        let mut model = geometry_engine::primitives::topology_builder::BRepModel::new();
        let outcome = crate::replay::rebuild_model_from_events(&mut model, &events);
        assert_eq!(outcome.events_skipped, 0, "{:?}", outcome.first_failure);
        assert_eq!(outcome.events_applied, 4);
        assert_eq!(model.solids.len(), 1);

        // Through the frame cache and the rebuild certificate: applied, and
        // no target event is a feature verdict (not Stale, not Rebuilt).
        let frames = crate::frames::FrameCache::new(16);
        let (_, outcome, _) = frames.replay(&events);
        assert_eq!(outcome.events_skipped, 0);
        let (_, cert) =
            crate::rebuild_certificate::certify_rebuild_with_frames(&events, None, &frames);
        assert!(cert.is_sound, "{cert:?}");
        assert_eq!(cert.verdicts.len(), 1, "only the box: {:?}", cert.verdicts);
        let (_, cert) = crate::rebuild_certificate::certify_rebuild(&events, None);
        assert_eq!(cert.verdicts.len(), 1, "only the box: {:?}", cert.verdicts);
        // Each kind replays on its own as a clean no-op, too.
        for e in &events[1..] {
            let mut assemblies = crate::replay::AssemblyStore::default();
            let mut remap = std::collections::HashMap::new();
            crate::replay::apply_event(&mut model, &mut assemblies, e, &mut remap)
                .unwrap_or_else(|err| panic!("{e:?} must replay as a no-op: {err}"));
        }
    }

    /// A target's sizes are requirements, not modelling parameters: none of
    /// them is offered as a size to edit.
    #[test]
    fn target_sizes_are_not_editable_parameters() {
        let events = vec![
            box_event(1),
            declare(2, vec![plate(), hole(8.0)]),
            amend(3, hole(9.0), "bigger"),
        ];
        let params = crate::dimension_drive::editable_parameters(&events);
        assert!(
            !params.is_empty() && params.iter().all(|p| p.sequence == 1),
            "only the box's sizes are editable: {params:?}"
        );
    }

    #[test]
    fn part_graph_kinds_are_named() {
        assert!(is_part_graph_kind(TARGET_DECLARE));
        assert!(is_part_graph_kind(TARGET_AMEND));
        assert!(is_part_graph_kind(NODE_COMPLETE));
        assert!(is_part_graph_kind("target.approve"));
        assert!(!is_part_graph_kind("create_box_3d"));
        assert!(!is_part_graph_kind("param.mould"));
        assert!(!is_part_graph_kind("node.completed"));
    }
}
