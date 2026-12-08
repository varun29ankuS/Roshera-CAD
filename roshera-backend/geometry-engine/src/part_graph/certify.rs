//! The target certificate (spec §5 step 2): before anything is built, the
//! kernel says whether the target is FULLY DEFINED -- every node's sizes are
//! stated with a tolerance a measurement can be judged against, every node is
//! placed, every reference resolves, nothing depends on itself -- or lists
//! exactly what is missing or contradictory, the way a sketch's DOF
//! certificate does. And the target hash: the content hash a person's
//! approval is bound to, so any later amendment voids the approval (D7).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::target::{
    required_parameters, FaceRole, FeatureKind, NodeId, PatternLayout, PlacementAxis, Reference,
    Relation, Size, TargetNode,
};

/// What the target certificate found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetCertificate {
    /// True only when `issues` is empty.
    pub fully_defined: bool,
    /// Every missing or contradictory piece, node by node, in node order.
    pub issues: Vec<TargetIssue>,
}

/// One reason a target is not fully defined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetIssue {
    /// A size the node's kind requires is not stated.
    MissingParameter { node: NodeId, name: String },
    /// A size (or placement value) has no tolerance a measurement can be
    /// judged against: its limits do not resolve (a fit class outside the
    /// ISO 286 tables), are not finite, or are inverted.
    MissingTolerance { node: NodeId, name: String },
    /// The node is not placed in every in-plane direction its kind needs;
    /// `free` names the directions left free.
    UnderPlaced {
        node: NodeId,
        free: Vec<PlacementAxis>,
    },
    /// The node's kind needs a relation it does not state (a hole the face it
    /// sits on, a fillet the edges it rounds); `needs` says which, in words.
    MissingRelation { node: NodeId, needs: String },
    /// The node refers to a node the target does not declare.
    UnknownReference { node: NodeId, reference: String },
    /// The node refers to a datum the target does not declare.
    UnknownDatum { node: NodeId, label: String },
    /// These nodes depend on each other in a cycle (sorted by id).
    DependencyCycle(Vec<NodeId>),
    /// A Freeform node with no measurable check: it could never be verified.
    FreeformWithoutChecks(NodeId),
    /// Two entries of the target carry the same node id.
    DuplicateId(NodeId),
}

/// The relation a positioned feature (a hole, a boss, a pocket, ...) needs.
const NEEDS_FACE: &str = "the face it sits on (an on-face relation)";
/// The relation an edge feature (a fillet, a chamfer) needs.
const NEEDS_EDGES: &str = "the edges it rounds (an edges relation)";
/// The relation a thread needs.
const NEEDS_HOST: &str = "the hole or boss it is cut on (a concentric or coaxial relation)";
/// In-plane positions a positioned feature needs.
const IN_PLANE_POSITIONS: usize = 2;

/// Certify `nodes` against the declared `datums`. Issues come node by node in
/// id order, then the dependency cycles, so the same target always reads the
/// same way.
pub fn certify_target(
    nodes: &BTreeMap<NodeId, TargetNode>,
    datums: &BTreeSet<String>,
) -> TargetCertificate {
    let mut issues = Vec::new();

    let mut seen: BTreeSet<&NodeId> = BTreeSet::new();
    for node in nodes.values() {
        if !seen.insert(&node.id) {
            issues.push(TargetIssue::DuplicateId(node.id.clone()));
        }
    }

    for node in nodes.values() {
        certify_node(node, nodes, datums, &mut issues);
    }

    for cycle in dependency_cycles(nodes) {
        issues.push(TargetIssue::DependencyCycle(cycle));
    }

    TargetCertificate {
        fully_defined: issues.is_empty(),
        issues,
    }
}

fn certify_node(
    node: &TargetNode,
    nodes: &BTreeMap<NodeId, TargetNode>,
    datums: &BTreeSet<String>,
    issues: &mut Vec<TargetIssue>,
) {
    let id = &node.id;

    // Sizes: every required one stated, every stated one with a tolerance.
    for name in required_parameters(&node.kind) {
        if !node.parameters.contains_key(*name) {
            issues.push(TargetIssue::MissingParameter {
                node: id.clone(),
                name: (*name).to_string(),
            });
        }
    }
    for (name, size) in &node.parameters {
        if !has_tolerance(size) {
            issues.push(TargetIssue::MissingTolerance {
                node: id.clone(),
                name: name.clone(),
            });
        }
    }
    for dim in &node.placement {
        if !has_tolerance(&dim.value) {
            issues.push(TargetIssue::MissingTolerance {
                node: id.clone(),
                name: format!("position {}", axis_word(&dim.axis)),
            });
        }
    }

    // Placement and the relations the kind needs.
    match &node.kind {
        FeatureKind::Hole { .. }
        | FeatureKind::Boss
        | FeatureKind::Pocket
        | FeatureKind::Slot
        | FeatureKind::Rib
        | FeatureKind::Cut => {
            let face = node.relations.iter().find_map(|r| match r {
                Relation::OnFace { role, .. } => Some(*role),
                _ => None,
            });
            if face.is_none() {
                issues.push(TargetIssue::MissingRelation {
                    node: id.clone(),
                    needs: NEEDS_FACE.to_string(),
                });
            }
            let free = free_in_plane(node, face);
            if !free.is_empty() {
                issues.push(TargetIssue::UnderPlaced {
                    node: id.clone(),
                    free,
                });
            }
        }
        FeatureKind::Fillet | FeatureKind::Chamfer => {
            if !node
                .relations
                .iter()
                .any(|r| matches!(r, Relation::Edges { .. }))
            {
                issues.push(TargetIssue::MissingRelation {
                    node: id.clone(),
                    needs: NEEDS_EDGES.to_string(),
                });
            }
        }
        FeatureKind::Thread => {
            if !node
                .relations
                .iter()
                .any(|r| matches!(r, Relation::Concentric(_) | Relation::Coaxial(_)))
            {
                issues.push(TargetIssue::MissingRelation {
                    node: id.clone(),
                    needs: NEEDS_HOST.to_string(),
                });
            }
        }
        FeatureKind::Freeform { checks, .. } => {
            if checks.iter().all(|c| c.trim().is_empty()) {
                issues.push(TargetIssue::FreeformWithoutChecks(id.clone()));
            }
        }
        // A body is placed by the part frame (or not at all); a shell by the
        // body it hollows; a pattern by its layout's sizes, checked above.
        FeatureKind::Body { .. } | FeatureKind::Shell | FeatureKind::Pattern { .. } => {}
    }

    // References: every node and datum named must be declared.
    let mut unknown_nodes: BTreeSet<&NodeId> = BTreeSet::new();
    for dep in referenced_nodes(node) {
        if !nodes.contains_key(dep) {
            unknown_nodes.insert(dep);
        }
    }
    for dep in unknown_nodes {
        issues.push(TargetIssue::UnknownReference {
            node: id.clone(),
            reference: dep.to_string(),
        });
    }
    let mut unknown_datums: BTreeSet<&str> = BTreeSet::new();
    for label in referenced_datums(node) {
        if !datums.contains(label) {
            unknown_datums.insert(label);
        }
    }
    for label in unknown_datums {
        issues.push(TargetIssue::UnknownDatum {
            node: id.clone(),
            label: label.to_string(),
        });
    }
}

/// A size has a tolerance a measurement can be judged against: its limits
/// resolve, are finite, and are not inverted.
fn has_tolerance(size: &Size) -> bool {
    size.tol.nominal.is_finite()
        && size
            .tol
            .limit_range()
            .is_some_and(|(lower, upper)| lower.is_finite() && upper.is_finite() && lower <= upper)
}

/// The in-plane directions a positioned node leaves free. Placed when it has
/// two distinct positions IN THE PLANE OF ITS FACE, or a polar pair (radius
/// and angle).
///
/// A top or bottom face (or a floor, a rim) lies in X and Y of the part
/// frame, so only X, Y and named directions (`Along`) position on it -- a Z
/// dimension there runs along the feature's axis, not across the face. A
/// side face's plane is not known from its role alone, so every linear
/// direction counts and any of X, Y, Z may be the one left free.
fn free_in_plane(node: &TargetNode, face: Option<FaceRole>) -> Vec<PlacementAxis> {
    let axes: Vec<&PlacementAxis> = node.placement.iter().map(|d| &d.axis).collect();
    let has = |a: &PlacementAxis| axes.contains(&a);
    let polar = has(&PlacementAxis::Radius) || has(&PlacementAxis::Angle);
    if polar {
        return [PlacementAxis::Radius, PlacementAxis::Angle]
            .into_iter()
            .filter(|a| !has(a))
            .collect();
    }
    let candidates: &[PlacementAxis] = match face {
        Some(FaceRole::Top | FaceRole::Bottom | FaceRole::Floor | FaceRole::Rim) => {
            &[PlacementAxis::X, PlacementAxis::Y]
        }
        _ => &[PlacementAxis::X, PlacementAxis::Y, PlacementAxis::Z],
    };
    let in_plane =
        |a: &PlacementAxis| matches!(a, PlacementAxis::Along(_)) || candidates.contains(a);
    let linear: BTreeSet<&PlacementAxis> = axes.iter().copied().filter(|a| in_plane(a)).collect();
    if linear.len() >= IN_PLANE_POSITIONS {
        return Vec::new();
    }
    candidates
        .iter()
        .filter(|a| !linear.contains(a))
        .take(IN_PLANE_POSITIONS - linear.len())
        .cloned()
        .collect()
}

fn axis_word(axis: &PlacementAxis) -> String {
    match axis {
        PlacementAxis::X => "X".to_string(),
        PlacementAxis::Y => "Y".to_string(),
        PlacementAxis::Z => "Z".to_string(),
        PlacementAxis::Radius => "radius".to_string(),
        PlacementAxis::Angle => "angle".to_string(),
        PlacementAxis::Along(what) => format!("along {what}"),
    }
}

fn reference_node(r: &Reference) -> Option<&NodeId> {
    match r {
        Reference::NodeFace { node, .. } => Some(node),
        Reference::Frame | Reference::Datum(_) => None,
    }
}

fn reference_datum(r: &Reference) -> Option<&str> {
    match r {
        Reference::Datum(label) => Some(label),
        Reference::Frame | Reference::NodeFace { .. } => None,
    }
}

/// Every node `node` names: its placement references, its relations, the
/// node it patterns, the axis a circular pattern turns about.
fn referenced_nodes(node: &TargetNode) -> Vec<&NodeId> {
    let mut out: Vec<&NodeId> = node
        .placement
        .iter()
        .filter_map(|d| reference_node(&d.reference))
        .collect();
    for r in &node.relations {
        match r {
            Relation::OnFace { node, .. } | Relation::Edges { of: node, .. } => out.push(node),
            Relation::Concentric(n)
            | Relation::Coaxial(n)
            | Relation::Parallel(n)
            | Relation::Perpendicular(n)
            | Relation::EqualTo(n) => out.push(n),
            Relation::SymmetricAbout(reference) => out.extend(reference_node(reference)),
        }
    }
    if let FeatureKind::Pattern { of, layout } = &node.kind {
        out.push(of);
        if let PatternLayout::Circular { about } = layout {
            out.extend(reference_node(about));
        }
    }
    out
}

/// Every datum label `node` names: placement references, symmetry
/// references, a circular pattern's axis, and its GD&T frames' datums.
fn referenced_datums(node: &TargetNode) -> Vec<&str> {
    let mut out: Vec<&str> = node
        .placement
        .iter()
        .filter_map(|d| reference_datum(&d.reference))
        .collect();
    for r in &node.relations {
        if let Relation::SymmetricAbout(reference) = r {
            out.extend(reference_datum(reference));
        }
    }
    if let FeatureKind::Pattern {
        layout: PatternLayout::Circular { about },
        ..
    } = &node.kind
    {
        out.extend(reference_datum(about));
    }
    for frame in &node.requirements {
        out.extend(frame.datum_refs.iter().map(|d| d.label.as_str()));
    }
    out
}

/// The nodes `node` depends on (spec §4.5 `depends_on`): those its placement
/// is measured from, those it relates to, and the node it patterns. Derived,
/// never stored; it gives the build order and a change's reach.
pub fn depends_on(node: &TargetNode) -> BTreeSet<NodeId> {
    referenced_nodes(node).into_iter().cloned().collect()
}

/// The dependency cycles among the declared nodes (Tarjan's strongly
/// connected components): each component of two or more nodes, or one node
/// depending on itself, sorted by id. Edges to undeclared nodes are left to
/// [`TargetIssue::UnknownReference`].
fn dependency_cycles(nodes: &BTreeMap<NodeId, TargetNode>) -> Vec<Vec<NodeId>> {
    let ids: Vec<&NodeId> = nodes.keys().collect();
    let index_of: BTreeMap<&NodeId, usize> =
        ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let edges: Vec<Vec<usize>> = nodes
        .values()
        .map(|n| {
            depends_on(n)
                .iter()
                .filter_map(|d| index_of.get(d).copied())
                .collect()
        })
        .collect();

    struct Tarjan<'a> {
        edges: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        components: Vec<Vec<usize>>,
    }
    impl Tarjan<'_> {
        fn visit(&mut self, v: usize) {
            self.index[v] = Some(self.next);
            self.low[v] = self.next;
            self.next += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.edges[v] {
                match self.index[w] {
                    None => {
                        self.visit(w);
                        self.low[v] = self.low[v].min(self.low[w]);
                    }
                    Some(iw) if self.on_stack[w] => self.low[v] = self.low[v].min(iw),
                    Some(_) => {}
                }
            }
            if Some(self.low[v]) == self.index[v] {
                let mut component = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                self.components.push(component);
            }
        }
    }

    let n = ids.len();
    let mut t = Tarjan {
        edges: &edges,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        components: Vec::new(),
    };
    for v in 0..n {
        if t.index[v].is_none() {
            t.visit(v);
        }
    }
    let mut cycles: Vec<Vec<NodeId>> = t
        .components
        .into_iter()
        .filter(|c| c.len() > 1 || c.iter().any(|&v| edges[v].contains(&v)))
        .map(|c| {
            let mut members: Vec<NodeId> = c.iter().map(|&v| ids[v].clone()).collect();
            members.sort();
            members
        })
        .collect();
    cycles.sort();
    cycles
}

/// The target's content hash: the hex SHA-256 of its canonical JSON (nodes
/// keyed and ordered by id; each node's fields in declaration order, its
/// sizes ordered by name). The same target always hashes the same,
/// whatever order its nodes were declared in; any change to a size, a
/// tolerance, a placement, a relation or an intent changes it. Datums are
/// not part of it: an approval is bound to the nodes.
pub fn target_hash(nodes: &BTreeMap<NodeId, TargetNode>) -> String {
    // Every map key is a string and every value plain data, so the JSON
    // writer has nothing to refuse (a non-finite number is written `null`).
    // Were it ever to refuse, the hash must still be of the CONTENT -- an
    // empty fallback would give every target the same hash, and an approval
    // of one would pass for all -- so the fallback hashes the nodes' debug
    // form, which is as ordered and as complete.
    let canonical = serde_json::to_vec(nodes).unwrap_or_else(|_| format!("{nodes:?}").into_bytes());
    let digest = Sha256::digest(&canonical);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdt::model::DimensionalTolerance;
    use crate::part_graph::target::{
        BodyForm, EdgeSelector, FaceRole, FeatureKind, HoleForm, IntentSource, LengthOrAngle,
        NodeIntent, PlacementAxis, PlacementDim, Reference, Relation, Size,
    };

    fn mm(nominal: f64, tol: f64) -> Size {
        Size {
            tol: DimensionalTolerance::symmetric(nominal, tol),
            unit: LengthOrAngle::Millimetre,
        }
    }

    fn node(id: &str, kind: FeatureKind) -> TargetNode {
        TargetNode {
            id: NodeId::from(id),
            name: format!("node {id}"),
            kind,
            parameters: BTreeMap::new(),
            placement: Vec::new(),
            relations: Vec::new(),
            requirements: Vec::new(),
            intent: NodeIntent {
                text: "as drawn".to_string(),
                source: IntentSource::DesignRationale,
            },
        }
    }

    fn plate() -> TargetNode {
        let mut n = node(
            "T1",
            FeatureKind::Body {
                form: BodyForm::Prismatic,
            },
        );
        for (p, v) in [("length", 60.0), ("width", 40.0), ("height", 10.0)] {
            n.parameters.insert(p.to_string(), mm(v, 0.1));
        }
        n
    }

    fn hole(id: &str, x: f64, y: f64) -> TargetNode {
        let mut n = node(
            id,
            FeatureKind::Hole {
                form: HoleForm::Simple,
                through: true,
            },
        );
        n.parameters.insert("diameter".to_string(), mm(8.0, 0.05));
        n.placement = vec![
            PlacementDim {
                reference: Reference::Datum("A".to_string()),
                axis: PlacementAxis::X,
                value: mm(x, 0.1),
            },
            PlacementDim {
                reference: Reference::Datum("B".to_string()),
                axis: PlacementAxis::Y,
                value: mm(y, 0.1),
            },
        ];
        n.relations = vec![Relation::OnFace {
            node: NodeId::from("T1"),
            role: FaceRole::Top,
        }];
        n
    }

    fn target(nodes: Vec<TargetNode>) -> BTreeMap<NodeId, TargetNode> {
        nodes.into_iter().map(|n| (n.id.clone(), n)).collect()
    }

    fn datums() -> BTreeSet<String> {
        ["A", "B"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_complete_plate_with_two_holes_is_fully_defined() {
        let nodes = target(vec![
            plate(),
            hole("T2", 15.0, 20.0),
            hole("T3", 45.0, 20.0),
        ]);
        let cert = certify_target(&nodes, &datums());
        assert!(cert.fully_defined, "issues: {:?}", cert.issues);
        assert!(cert.issues.is_empty(), "issues: {:?}", cert.issues);
    }

    #[test]
    fn a_hole_without_diameter_is_missing_a_parameter() {
        let mut h = hole("T2", 15.0, 20.0);
        h.parameters.clear();
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert!(!cert.fully_defined);
        assert_eq!(
            cert.issues,
            vec![TargetIssue::MissingParameter {
                node: NodeId::from("T2"),
                name: "diameter".to_string(),
            }]
        );
    }

    #[test]
    fn a_hole_with_one_position_is_under_placed() {
        let mut h = hole("T2", 15.0, 20.0);
        h.placement.truncate(1);
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert!(!cert.fully_defined);
        assert_eq!(
            cert.issues,
            vec![TargetIssue::UnderPlaced {
                node: NodeId::from("T2"),
                free: vec![PlacementAxis::Y],
            }]
        );
        // A polar placement needs both its radius and its angle.
        let mut polar = hole("T2", 15.0, 20.0);
        polar.placement = vec![PlacementDim {
            reference: Reference::Datum("A".to_string()),
            axis: PlacementAxis::Radius,
            value: mm(25.0, 0.1),
        }];
        let cert = certify_target(&target(vec![plate(), polar]), &datums());
        assert_eq!(
            cert.issues,
            vec![TargetIssue::UnderPlaced {
                node: NodeId::from("T2"),
                free: vec![PlacementAxis::Angle],
            }]
        );
    }

    /// A hole on the top face lies in the X-Y plane: an X and a Z dimension
    /// leave Y free (Z is along the hole, not a position on the face).
    #[test]
    fn a_hole_on_the_top_placed_by_x_and_z_is_under_placed() {
        let mut h = hole("T2", 15.0, 20.0);
        h.placement[1].axis = PlacementAxis::Z;
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert!(!cert.fully_defined);
        assert_eq!(
            cert.issues,
            vec![TargetIssue::UnderPlaced {
                node: NodeId::from("T2"),
                free: vec![PlacementAxis::Y],
            }]
        );
    }

    #[test]
    fn a_hole_on_no_face_is_named() {
        let mut h = hole("T2", 15.0, 20.0);
        h.relations.clear();
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert_eq!(
            cert.issues,
            vec![TargetIssue::MissingRelation {
                node: NodeId::from("T2"),
                needs: "the face it sits on (an on-face relation)".to_string(),
            }]
        );
    }

    #[test]
    fn a_reference_to_an_undeclared_node_is_unknown() {
        let mut h = hole("T2", 15.0, 20.0);
        h.relations = vec![Relation::OnFace {
            node: NodeId::from("T9"),
            role: FaceRole::Top,
        }];
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert!(!cert.fully_defined);
        assert_eq!(
            cert.issues,
            vec![TargetIssue::UnknownReference {
                node: NodeId::from("T2"),
                reference: "T9".to_string(),
            }]
        );
    }

    #[test]
    fn an_undeclared_datum_is_unknown() {
        let cert = certify_target(
            &target(vec![plate(), hole("T2", 15.0, 20.0)]),
            &["A".to_string()].into_iter().collect(),
        );
        assert_eq!(
            cert.issues,
            vec![TargetIssue::UnknownDatum {
                node: NodeId::from("T2"),
                label: "B".to_string(),
            }]
        );
    }

    #[test]
    fn a_cycle_is_named() {
        let mut t2 = hole("T2", 15.0, 20.0);
        t2.relations = vec![Relation::OnFace {
            node: NodeId::from("T3"),
            role: FaceRole::Top,
        }];
        let mut t3 = hole("T3", 45.0, 20.0);
        t3.relations = vec![Relation::OnFace {
            node: NodeId::from("T2"),
            role: FaceRole::Top,
        }];
        let cert = certify_target(&target(vec![plate(), t2, t3]), &datums());
        assert!(!cert.fully_defined);
        assert_eq!(
            cert.issues,
            vec![TargetIssue::DependencyCycle(vec![
                NodeId::from("T2"),
                NodeId::from("T3")
            ])]
        );
    }

    #[test]
    fn the_hash_changes_when_a_size_changes_and_not_when_reordered() {
        let forward = target(vec![
            plate(),
            hole("T2", 15.0, 20.0),
            hole("T3", 45.0, 20.0),
        ]);
        let backward = target(vec![
            hole("T3", 45.0, 20.0),
            hole("T2", 15.0, 20.0),
            plate(),
        ]);
        let h = target_hash(&forward);
        assert_eq!(h.len(), 64, "hex SHA-256: {h}");
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()), "{h}");
        assert_eq!(h, target_hash(&backward));

        let mut bigger = forward.clone();
        if let Some(n) = bigger.get_mut(&NodeId::from("T2")) {
            n.parameters.insert("diameter".to_string(), mm(8.2, 0.05));
        }
        assert_ne!(h, target_hash(&bigger));
        let mut looser = forward.clone();
        if let Some(n) = looser.get_mut(&NodeId::from("T2")) {
            n.parameters.insert("diameter".to_string(), mm(8.0, 0.1));
        }
        assert_ne!(h, target_hash(&looser));
    }

    #[test]
    fn a_fillet_needs_its_edges_and_a_freeform_its_checks() {
        let mut f = node("T4", FeatureKind::Fillet);
        f.parameters.insert("radius".to_string(), mm(2.0, 0.1));
        let free = node(
            "T5",
            FeatureKind::Freeform {
                description: "a cam lobe".to_string(),
                checks: Vec::new(),
            },
        );
        let cert = certify_target(&target(vec![plate(), f.clone(), free]), &datums());
        assert_eq!(
            cert.issues,
            vec![
                TargetIssue::MissingRelation {
                    node: NodeId::from("T4"),
                    needs: "the edges it rounds (an edges relation)".to_string(),
                },
                TargetIssue::FreeformWithoutChecks(NodeId::from("T5")),
            ]
        );
        f.relations = vec![Relation::Edges {
            of: NodeId::from("T1"),
            selector: EdgeSelector::ParallelTo(PlacementAxis::Z),
        }];
        let cert = certify_target(&target(vec![plate(), f]), &datums());
        assert!(cert.fully_defined, "issues: {:?}", cert.issues);
    }

    /// A size whose limits cannot be resolved -- a fit class the ISO 286
    /// tables do not cover -- has no tolerance a measurement can be judged
    /// against.
    #[test]
    fn a_size_without_a_resolvable_tolerance_is_missing_one() {
        let mut h = hole("T2", 15.0, 20.0);
        h.parameters.insert(
            "diameter".to_string(),
            Size {
                tol: DimensionalTolerance::fit(8.0, "Q99"),
                unit: LengthOrAngle::Millimetre,
            },
        );
        let cert = certify_target(&target(vec![plate(), h]), &datums());
        assert_eq!(
            cert.issues,
            vec![TargetIssue::MissingTolerance {
                node: NodeId::from("T2"),
                name: "diameter".to_string(),
            }]
        );
    }

    /// Two entries carrying the same node id under different keys are one id
    /// declared twice.
    #[test]
    fn one_id_under_two_keys_is_a_duplicate() {
        let mut nodes = target(vec![plate(), hole("T2", 15.0, 20.0)]);
        nodes.insert(NodeId::from("T3"), hole("T2", 45.0, 20.0));
        let cert = certify_target(&nodes, &datums());
        assert!(cert
            .issues
            .contains(&TargetIssue::DuplicateId(NodeId::from("T2"))));
    }

    #[test]
    fn depends_on_reads_placement_relations_and_pattern() {
        let mut t3 = node(
            "T3",
            FeatureKind::Pattern {
                of: NodeId::from("T2"),
                layout: crate::part_graph::target::PatternLayout::Linear {
                    along: PlacementAxis::X,
                },
            },
        );
        t3.placement = vec![PlacementDim {
            reference: Reference::NodeFace {
                node: NodeId::from("T1"),
                role: FaceRole::Side(1),
            },
            axis: PlacementAxis::X,
            value: mm(15.0, 0.1),
        }];
        t3.relations = vec![Relation::Parallel(NodeId::from("T5"))];
        let deps = depends_on(&t3);
        let want: BTreeSet<NodeId> = ["T1", "T2", "T5"]
            .iter()
            .map(|s| NodeId::from(*s))
            .collect();
        assert_eq!(deps, want);
    }
}
