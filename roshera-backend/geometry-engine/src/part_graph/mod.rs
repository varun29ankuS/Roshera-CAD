//! The part graph's TARGET layer (vault spec `2026-12-07-part-graph-design.md`
//! §4.2, §9 D1-D8): what a part is required to be, node by node, the way a
//! drawing states it -- each feature's kind, its sizes with their tolerances,
//! where it sits measured from datums or other features, its GD&T, and why it
//! exists.
//!
//! * [`target`] -- the node types and the graph a target belongs to.
//! * [`certify`] -- the target certificate (is every node fully defined and
//!   consistent?) and the target hash an approval is bound to.
//!
//! Pure data and pure functions: no model, no I/O. The target itself is a
//! projection of `target.declare` / `target.amend` timeline events
//! (`timeline_engine::part_graph_projection`).

pub mod certify;
pub mod fingerprint;
pub mod measure;
pub mod target;

pub use certify::{
    certify_target, depends_on, freedom_words, target_hash, Freedom, NodeFreedom,
    TargetCertificate, TargetIssue,
};
pub use fingerprint::{same_geometry, solid_fingerprint, SolidFingerprint};
pub use target::{
    required_parameters, BodyForm, CheckResult, EdgeSelector, FaceRole, FeatureKind, GraphKind,
    GraphRef, HoleForm, IntentSource, LengthOrAngle, NodeId, NodeIntent, NodeStatus, PatternLayout,
    PlacementAxis, PlacementDim, Reference, Relation, Size, TargetNode,
};
