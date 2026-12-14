//! The part graph over the wire (vault spec `2026-12-07-part-graph-design.md`
//! §5, D1-D8, §10, §11; plan Tasks 6, 7, 9).
//!
//! * The TARGET of a graph is a projection of its `target.declare` /
//!   `target.amend` / `node.complete` events
//!   ([`timeline_engine::part_graph_projection`]); these routes record them.
//! * A person's APPROVAL and WAIVERS live in the hash-chained audit log,
//!   bound to the target hash (an approval) or the node's own hash (a
//!   waiver), so an amendment voids them.
//! * Every gate is a Cedar rule (`policy/policies/part_graph.cedar`): the
//!   kernel measures the facts, the policy decides.
//! * Every geometry result on a targeted part carries the bounded DELTA of
//!   the graph the kernel measured ([`attach_delta`], from
//!   `certified_response_given`).
//!
//! The graph a request acts on is named by its SCOPE: a pinned part
//! document (`X-Roshera-Part-Id`) is graph `{part, "part:<uuid>"}`, which
//! exists before any geometry; in the legacy document model a target names
//! one solid, keyed by its part key (`part_identity::part_key`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use geometry_engine::operations::recorder::{OperationRecorder as _, RecordedOperation};
use geometry_engine::part_graph::fingerprint::{solid_fingerprint, SolidFingerprint};
use geometry_engine::part_graph::measure::{
    measure_node, unplanned_features, MeasureFrame, NodeMeasurement,
};
use geometry_engine::part_graph::{
    certify_target, depends_on, freedom_words, target_hash, CheckResult, FeatureKind, GraphKind,
    GraphRef, NodeId, NodeIntent, NodeStatus, PlacementDim, Reference, Relation, Size,
    TargetCertificate, TargetNode,
};
use geometry_engine::primitives::persistent_id::PersistentId;
use geometry_engine::primitives::topology_builder::BRepModel;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use timeline_engine::part_graph_projection::{
    is_part_graph_kind, project_targets, TargetSet, NODE_COMPLETE, NODE_FACET, TARGET_AMEND,
    TARGET_DECLARE,
};
use timeline_engine::recorder_bridge::{NodeContext, NODE_OVERRIDE};
use timeline_engine::{BranchId, Operation, TimelineEvent};
use tokio::sync::RwLock;

use crate::auth_middleware::AuthInfo;
use crate::error_catalog::{ApiError, ErrorCode};
use crate::part_identity::{part_key, scope_of};
use crate::part_mgr::{ActiveModelKeyed, ModelKey};
use crate::policy::{
    self, DrawingAction, HistoryFacts, PartGraphFacts, PolicyDecision, Principal, Resource,
};
use crate::AppState;

/// The header a call names its target node in.
pub(crate) const NODE_HEADER: &str = "x-roshera-node";
/// The audit-log kind of a person's approval of a target.
pub(crate) const APPROVE_KIND: &str = "target.approve";
/// The audit-log kind of a person's waiver of one node.
pub(crate) const WAIVE_KIND: &str = "target.waive";
/// The most nodes one delta lists; the rest are counted as `omitted`.
pub const DELTA_MAX_LINES: usize = 12;
/// The least time measurement may take per step (spec §8): max of this and
/// [`MEASURE_BUDGET_SHARE`] of the operation's own time.
const MEASURE_BUDGET_MIN_MS: u128 = 100;
/// The share of the operation's own time measurement may take.
const MEASURE_BUDGET_SHARE: f64 = 0.25;

/// How much measuring one graph build may do.
///
/// The time budget is the per-step delta's (spec "Speed": the delta stays
/// within max(100 ms, 25 % of the op's time) and names what it deferred). A
/// node's completion (D5: `node.complete` triggers measurement) and the
/// whole-graph query (the graph "is fetched by query") are asked FOR the
/// measurement: they measure every completed node, so their answer -- and the
/// graph hash -- depends on the events alone, never on how busy the machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MeasureBudget {
    /// A geometry step's delta: stop measuring after this many milliseconds
    /// and list the rest as deferred.
    PerStep(u128),
    /// Measure every completed node; nothing is deferred, whatever the time.
    Full,
}

/// The non-GET routes that change geometry: a call to one of them on a part
/// whose target is approved must name its node
/// (`part_graph.targeted_part_needs_tag`). Every kernel-mutation route of the
/// geometry family is under `/api/geometry`; sketches become geometry when
/// extruded or revolved; a mould changes a recorded size.
const GEOMETRY_PREFIXES: &[&str] = &["/api/geometry"];
/// Sketch routes whose last segment makes geometry.
const SKETCH_PREFIXES: &[&str] = &["/api/psketch/", "/api/csketch/", "/api/sketch/"];
const SKETCH_GEOMETRY_VERBS: &[&str] = &["extrude", "revolve"];
const MOULD_ROUTE: &str = "/api/timeline/mould";

/// Whether a request changes geometry (see [`GEOMETRY_PREFIXES`]).
pub(crate) fn is_geometry_mutation(method: &Method, path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    GEOMETRY_PREFIXES
        .iter()
        .any(|p| path == *p || path.starts_with(&format!("{p}/")))
        || path == MOULD_ROUTE
        || (SKETCH_PREFIXES.iter().any(|p| path.starts_with(p))
            && path
                .rsplit('/')
                .next()
                .is_some_and(|last| SKETCH_GEOMETRY_VERBS.contains(&last)))
}

// ── The target of a graph, from the events and the audit log ───────────

/// A graph's target as the history and the audit log state it now.
#[derive(Debug, Clone)]
pub(crate) struct TargetContext {
    pub graph: GraphRef,
    pub set: TargetSet,
    pub hash: String,
    pub certificate: TargetCertificate,
    /// A person's approval in the audit log is of `hash`.
    pub approved: bool,
    /// Each waived node: (by, reason), bound to the node as it is now.
    pub waivers: BTreeMap<NodeId, (String, String)>,
    /// How many `node.complete` events each node has.
    pub completions: BTreeMap<NodeId, usize>,
    /// The persistent id of the as-built solid, as the latest completion of
    /// the graph recorded it (survives a restart and a replay).
    pub as_built_pid: Option<u128>,
    /// The solids the events tagged for this graph output (recorded ids),
    /// in history order: the stock first, then tools and results.
    pub tagged_solids: Vec<u32>,
    /// The node this request builds for (`X-Roshera-Node`), when it is one
    /// of this graph's.
    pub tagged_here: Option<NodeId>,
    /// The model's scope (`part:<uuid>` / `doc:<id>`).
    pub scope: String,
}

tokio::task_local! {
    /// The target of the part a geometry request acts on, read before the
    /// operation by [`node_tag_layer`] and measured against the result by
    /// [`attach_delta`] on the same request task.
    pub(crate) static PART_GRAPH_SCOPE: Arc<TargetContext>;
}

/// The applied history of the recording branch, every queued record landed.
async fn history(state: &AppState) -> Result<Vec<TimelineEvent>, ApiError> {
    let _ = state.timeline_recorder.settle().await;
    crate::handlers::timeline::applied_events(state, &state.timeline_recorder.branch_id())
        .await
        .map_err(|s| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the history could not be read ({s}), so no target can be projected"),
            )
        })
}

/// The hash of one node as it is now: a waiver is bound to it.
fn node_hash(node: &TargetNode) -> String {
    let mut one = BTreeMap::new();
    one.insert(node.id.clone(), node.clone());
    target_hash(&one)
}

fn graph_param(params: &Value) -> Option<GraphRef> {
    serde_json::from_value(params.get("graph")?.clone()).ok()
}

/// The hash a person's LATEST approval of `graph` names, from the audit log.
pub(crate) fn approved_hash(state: &AppState, graph: &GraphRef) -> Option<String> {
    state
        .audit_log
        .entries()
        .into_iter()
        .rev()
        .filter(|e| e.kind == APPROVE_KIND)
        .find(|e| graph_param(&e.params).as_ref() == Some(graph))
        .and_then(|e| e.params["target_hash"].as_str().map(str::to_string))
}

/// Each node's latest waiver that is still bound to the node as it is.
fn waivers(
    state: &AppState,
    graph: &GraphRef,
    set: &TargetSet,
) -> BTreeMap<NodeId, (String, String)> {
    let mut out = BTreeMap::new();
    for e in state.audit_log.entries() {
        if e.kind != WAIVE_KIND || graph_param(&e.params).as_ref() != Some(graph) {
            continue;
        }
        let Some(node) = e.params["node"].as_str().map(NodeId::from) else {
            continue;
        };
        let current = set.nodes.get(&node).map(node_hash);
        if current.is_some() && current.as_deref() == e.params["node_hash"].as_str() {
            out.insert(
                node,
                (
                    e.params["by"].as_str().unwrap_or_default().to_string(),
                    e.params["reason"].as_str().unwrap_or_default().to_string(),
                ),
            );
        } else {
            out.remove(&node);
        }
    }
    out
}

/// The solids the events tagged for `graph` output (recorded ids), in
/// history order.
fn tagged_solids_of(events: &[TimelineEvent], graph: &GraphRef) -> Vec<u32> {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    let mut out = Vec::new();
    for e in ordered {
        let Operation::Generic { parameters, .. } = &e.operation else {
            continue;
        };
        let tagged = parameters
            .get("facets")
            .and_then(|f| f.get(NODE_FACET))
            .and_then(graph_param);
        if tagged.as_ref() != Some(graph) {
            continue;
        }
        out.extend(
            parameters["outputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o.as_str()?.strip_prefix("solid:")?.parse::<u32>().ok()),
        );
    }
    out
}

/// The solid that realises the graph (D1): the EARLIEST solid made for it
/// that is still in the model. The stock is made first; a tool made for a
/// node (a cutting cylinder) comes later and is consumed by the boolean,
/// whose result keeps the stock's identity -- so a tool is never taken for
/// the part while the part is there.
/// How many times each node of `graph` was completed, and the persistent
/// id of the as-built solid its latest completion recorded.
fn completions_of(
    events: &[TimelineEvent],
    graph: &GraphRef,
) -> (BTreeMap<NodeId, usize>, Option<u128>) {
    let mut ordered: Vec<&TimelineEvent> = events.iter().collect();
    ordered.sort_by_key(|e| e.sequence_number);
    let mut counts: BTreeMap<NodeId, usize> = BTreeMap::new();
    let mut pid = None;
    for e in ordered {
        let Operation::Generic {
            command_type,
            parameters,
        } = &e.operation
        else {
            continue;
        };
        if command_type != NODE_COMPLETE {
            continue;
        }
        let params = parameters.get("params").unwrap_or(parameters);
        if graph_param(params).as_ref() != Some(graph) {
            continue;
        }
        if let Some(node) = params["node"].as_str() {
            *counts.entry(NodeId::from(node)).or_default() += 1;
        }
        if let Some(p) = params["as_built"]
            .as_str()
            .and_then(|h| u128::from_str_radix(h, 16).ok())
        {
            pid = Some(p);
        }
    }
    (counts, pid)
}

fn pick_as_built(ctx: &TargetContext, model: &BRepModel) -> Option<u32> {
    // By persistent id first: the part a completion was measured on, found
    // again in whatever model this is (the live one, or a replay of it).
    if let Some(s) = ctx
        .as_built_pid
        .and_then(|p| model.solid_by_pid(PersistentId(p)))
        .filter(|s| model.solids.get(*s).is_some())
    {
        return Some(s);
    }
    ctx.tagged_solids
        .iter()
        .copied()
        .find(|s| model.solids.get(*s).is_some())
}

fn context_of(
    state: &AppState,
    graph: GraphRef,
    set: TargetSet,
    events: &[TimelineEvent],
    scope: String,
) -> TargetContext {
    let hash = target_hash(&set.nodes);
    let certificate = certify_target(&set.nodes, &set.datums);
    let approved = approved_hash(state, &graph).as_deref() == Some(hash.as_str());
    let waivers = waivers(state, &graph, &set);
    let (completions, as_built_pid) = completions_of(events, &graph);
    let tagged_solids = tagged_solids_of(events, &graph);
    TargetContext {
        graph,
        set,
        hash,
        certificate,
        approved,
        waivers,
        tagged_solids,
        completions,
        as_built_pid,
        tagged_here: None,
        scope,
    }
}

// ── Which graph a request names ─────────────────────────────────────────

/// The model a request addresses, its scope, and whether it is a pinned
/// part document.
async fn model_of(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Arc<RwLock<BRepModel>>, String, bool), ApiError> {
    let ActiveModelKeyed(model, key) = crate::part_mgr::resolve_keyed(state, headers).await?;
    let pinned = matches!(key, ModelKey::Part { .. });
    Ok((model, scope_of(&key), pinned))
}

/// The graph a request names: a pinned part's own scope; in the legacy model
/// the part key of `solid_id`, or the one graph the scope has. `Ok(None)`:
/// the legacy scope has no graph and names no solid.
async fn graph_of(
    state: &AppState,
    headers: &HeaderMap,
    solid_id: Option<u32>,
    targets: &BTreeMap<GraphRef, TargetSet>,
) -> Result<Option<(GraphRef, Arc<RwLock<BRepModel>>, String)>, ApiError> {
    let (model, scope, pinned) = model_of(state, headers).await?;
    if pinned {
        let graph = GraphRef {
            kind: GraphKind::Part,
            key: scope.clone(),
        };
        return Ok(Some((graph, model, scope)));
    }
    if let Some(solid) = solid_id {
        let key = {
            let m = model.read().await;
            if m.solids.get(solid).is_none() {
                return Err(ApiError::new(
                    ErrorCode::SolidNotFound,
                    format!("solid {solid} is not a part of this document"),
                ));
            }
            part_key(&scope, &m, solid)
        };
        let graph = GraphRef {
            kind: GraphKind::Part,
            key,
        };
        return Ok(Some((graph, model, scope)));
    }
    let prefix = format!("{scope}/");
    let in_scope: Vec<&GraphRef> = targets
        .keys()
        .filter(|g| g.kind == GraphKind::Part && g.key.starts_with(&prefix))
        .collect();
    match in_scope.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(((*one).clone(), model, scope))),
        many => Err(ApiError::new(
            ErrorCode::PartGraphScopeUnresolved,
            "this document holds more than one targeted part: name the part with solid_id, \
             or open it as a part document",
        )
        .with_details(
            json!({ "candidates": many.iter().map(|g| g.key.clone()).collect::<Vec<_>>() }),
        )),
    }
}

/// [`graph_of`] for a route that must name a graph.
async fn require_graph(
    state: &AppState,
    headers: &HeaderMap,
    solid_id: Option<u32>,
    targets: &BTreeMap<GraphRef, TargetSet>,
) -> Result<(GraphRef, Arc<RwLock<BRepModel>>, String), ApiError> {
    if let Some(found) = graph_of(state, headers, solid_id, targets).await? {
        return Ok(found);
    }
    let solids: Vec<u32> = {
        let (model, _, _) = model_of(state, headers).await?;
        let m = model.read().await;
        let mut ids: Vec<u32> = m.solids.iter().map(|(id, _)| id).collect();
        ids.sort_unstable();
        ids
    };
    Err(ApiError::new(
        ErrorCode::PartGraphScopeUnresolved,
        "a target belongs to one part: open the part as a part document (X-Roshera-Part-Id), \
         or name its solid with solid_id",
    )
    .with_details(json!({ "candidates": solids })))
}

// ── Cedar ───────────────────────────────────────────────────────────────

fn resource_of(graph: &GraphRef) -> Resource {
    let kind = serde_json::to_value(graph.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{:?}", graph.kind));
    Resource::Target(format!("{kind}/{}", graph.key))
}

/// The refusal a part-graph rule means, in plain words, with its code.
fn refusal_of(policies: &[String]) -> (ErrorCode, &'static str) {
    const ORDER: &[(&str, ErrorCode, &str)] = &[
        (
            "part_graph.approval_is_human",
            ErrorCode::PolicyDenied,
            "only a person approves a target or waives a node of it, in the app",
        ),
        (
            "part_graph.approval_needs_interactive_session",
            ErrorCode::PolicyDenied,
            "approving or waiving needs a person logged in to the app (not an API key, not \
             the development bypass)",
        ),
        (
            "part_graph.build_needs_known_node",
            ErrorCode::UnknownTargetNode,
            "the node named is not a node of the target",
        ),
        (
            "part_graph.build_needs_approved_target",
            ErrorCode::TargetNotApproved,
            "the target is not approved as it is now: a person approves it before anything is \
             built for it (an amendment voids an approval)",
        ),
        (
            "part_graph.approve_needs_fully_defined",
            ErrorCode::TargetUndefined,
            "the target is not fully defined: it leaves sizes or positions open",
        ),
        (
            "part_graph.approve_needs_current_hash",
            ErrorCode::TargetChanged,
            "the target changed since you looked: review it again and approve what it is now",
        ),
        (
            "part_graph.waiver_needs_reason",
            ErrorCode::PolicyDenied,
            "a waiver carries the person's reason",
        ),
        (
            "part_graph.targeted_part_needs_tag",
            ErrorCode::PolicyDenied,
            "this part has an approved target: say which node the change builds \
             (X-Roshera-Node), or amend the target to add one. It is a core rule -- geometry \
             no node accounts for breaks the graph's progress -- and no installation rule \
             lifts it",
        ),
        (
            "part_graph.history_rewrite_needs_person",
            ErrorCode::PolicyDenied,
            "truncating or clearing the history is a person's act",
        ),
        (
            "part_graph.history_keeps_target",
            ErrorCode::PolicyDenied,
            "the history holds a part's target: change the target by amending it, or build \
             the alternative on a branch",
        ),
    ];
    ORDER
        .iter()
        .find(|(id, _, _)| policies.iter().any(|p| p == id))
        .map(|(_, code, words)| (*code, *words))
        .unwrap_or((ErrorCode::PolicyDenied, "the part-graph policy refuses it"))
}

/// Decide a part-graph act with Cedar; a refusal is recorded (`policy.denied`)
/// and returned typed, naming the rules that refused it.
fn decide<F: Serialize>(
    state: &AppState,
    principal: &Principal,
    action: DrawingAction,
    resource: &Resource,
    facts: &F,
) -> Result<PolicyDecision, ApiError> {
    let decision = policy::engine()?.authorize(principal, action, resource, facts)?;
    if decision.allowed() {
        return Ok(decision);
    }
    policy::approvals::record_denial(state, &decision);
    let (code, words) = refusal_of(&decision.policies);
    Err(ApiError::new(
        code,
        format!(
            "{} is refused by policy {}: {words}; nothing was changed{}",
            action.as_str(),
            decision.policies.join(", "),
            principal.rejected_credential_note().unwrap_or_default()
        ),
    )
    .with_details(json!({ "gate": "part_graph", "decision": decision })))
}

/// `e` with `extra`'s fields added to its details.
fn with_more(mut e: ApiError, extra: Value) -> ApiError {
    let mut details = e.details.take().unwrap_or_else(|| json!({}));
    if let (Value::Object(d), Value::Object(x)) = (&mut details, extra) {
        d.extend(x);
    }
    e.details = Some(details);
    e
}

fn facts(ctx: Option<&TargetContext>, node: Option<&NodeId>) -> PartGraphFacts {
    PartGraphFacts {
        logged_in: false,
        target_fully_defined: ctx.is_some_and(|c| c.certificate.fully_defined),
        hash_is_current: false,
        target_approved_current: ctx.is_some_and(|c| c.approved),
        node_in_target: match (ctx, node) {
            (Some(c), Some(n)) => c.set.nodes.contains_key(n),
            _ => false,
        },
        has_reason: false,
    }
}

// ── The tag layer (Task 7) ──────────────────────────────────────────────

/// Read `X-Roshera-Node`, decide it with Cedar, and scope the node and the
/// part's target on the request task:
///
/// * a call made for a node builds only for a node of an approved target
///   (`part_graph.build_needs_known_node`, `.build_needs_approved_target`);
/// * on a part whose target is approved, a geometry change made for no node
///   is refused (`part_graph.targeted_part_needs_tag`);
/// * a part with no target builds as it always has.
///
/// The part-graph routes themselves read their node from their body, never
/// from the header (the agent keeps sending it while it amends or completes).
pub(crate) async fn node_tag_layer(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(request).await;
    }
    let part_graph_route = path.starts_with("/api/part-graph");
    let geometry = is_geometry_mutation(&method, &path);
    let tagged = request.headers().contains_key(NODE_HEADER);
    if part_graph_route || geometry || tagged {
        // A step that would discard an undone target is refused BEFORE it
        // runs: after it, the model would hold a change its history refuses.
        let auth = request.extensions().get::<AuthInfo>().cloned();
        let principal = Principal::of_request(auth.as_ref(), request.headers());
        if let Err(e) = undone_target_guard(&state, &principal).await {
            return e.into_response();
        }
    }
    if part_graph_route {
        return next.run(request).await;
    }
    let node = request
        .headers()
        .get(NODE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(NodeId::from);
    if node.is_none() && !geometry {
        return next.run(request).await;
    }
    let headers = request.headers().clone();
    let auth = request.extensions().get::<AuthInfo>().cloned();
    match tag_decision(&state, &headers, auth.as_ref(), node).await {
        Ok(None) => next.run(request).await,
        Ok(Some(ctx)) => {
            let ctx = Arc::new(ctx);
            match ctx.tagged_here.clone() {
                Some(n) => {
                    let tag = NodeContext {
                        graph: ctx.graph.clone(),
                        node: n,
                    };
                    NODE_OVERRIDE
                        .scope(tag, PART_GRAPH_SCOPE.scope(ctx, next.run(request)))
                        .await
                }
                None => PART_GRAPH_SCOPE.scope(ctx, next.run(request)).await,
            }
        }
        Err(e) => e.into_response(),
    }
}

async fn tag_decision(
    state: &AppState,
    headers: &HeaderMap,
    auth: Option<&AuthInfo>,
    node: Option<NodeId>,
) -> Result<Option<TargetContext>, ApiError> {
    let principal = Principal::of_request(auth, headers);
    let events = history(state).await?;
    let mut targets = project_targets(&events);
    let found = graph_of(state, headers, None, &targets).await?;
    let ctx = found.and_then(|(graph, _, scope)| {
        targets
            .remove(&graph)
            .map(|set| context_of(state, graph, set, &events, scope))
    });
    match node {
        Some(node) => {
            let f = facts(ctx.as_ref(), Some(&node));
            let resource = ctx
                .as_ref()
                .map(|c| resource_of(&c.graph))
                .unwrap_or_else(|| Resource::Target("part/none".to_string()));
            decide(
                state,
                &principal,
                DrawingAction::BuildTaggedNode,
                &resource,
                &f,
            )
            .map_err(|e| with_more(e, json!({ "node": node.as_str() })))?;
            Ok(ctx.map(|mut c| {
                c.tagged_here = Some(node);
                c
            }))
        }
        None => {
            let Some(c) = ctx else {
                return Ok(None);
            };
            decide(
                state,
                &principal,
                DrawingAction::BuildUntaggedGeometry,
                &resource_of(&c.graph),
                &facts(Some(&c), None),
            )?;
            Ok(Some(c))
        }
    }
}

// ── The graph (Task 9) ──────────────────────────────────────────────────

/// One node of the graph as a person and an agent read it: the target's
/// own statement of the node (its sizes with their tolerances, where it is
/// placed, why it is there and where that came from -- a drawing callout,
/// a rule, a person) beside where the build stands on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeView {
    pub name: String,
    pub kind: FeatureKind,
    pub status: NodeStatus,
    pub checks: Vec<CheckResult>,
    pub depends_on: Vec<NodeId>,
    pub parameters: BTreeMap<String, Size>,
    pub placement: Vec<PlacementDim>,
    pub intent: NodeIntent,
}

/// How far the build is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub verified: usize,
    pub total: usize,
    pub building: usize,
    pub deviates: usize,
    pub failed: usize,
    pub waived: usize,
    /// The nodes that can be built next, in id order.
    pub ready: Vec<NodeId>,
}

/// The solid that realises the graph, and its part key (D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsBuilt {
    pub solid: u32,
    pub part_key: String,
}

/// One graph: its target, each node's status and checks, what is unplanned,
/// what is still to do, and how far the build is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartGraph {
    pub graph: GraphRef,
    pub target_hash: String,
    pub approved: bool,
    pub certificate: TargetCertificate,
    pub nodes: BTreeMap<NodeId, NodeView>,
    /// Recognised geometry no node accounts for, in words (D4).
    pub unplanned: Vec<String>,
    /// What must happen before a check can be measured (a datum to designate).
    pub todo: Vec<String>,
    pub progress: Progress,
    /// Every node Verified or Waived, and nothing unplanned.
    pub complete: bool,
    pub as_built: Option<AsBuilt>,
    /// Completed nodes not measured this step (over the step's budget).
    #[serde(default)]
    pub deferred: Vec<NodeId>,
    /// The completed nodes measured this step (the rest carried theirs).
    #[serde(default)]
    pub measured: Vec<NodeId>,
    /// The as-built solid's fingerprint this graph was measured on.
    #[serde(skip)]
    pub(crate) fingerprint: Option<SolidFingerprint>,
    /// How many times each node was completed, when this graph was built.
    #[serde(skip)]
    pub(crate) completions: BTreeMap<NodeId, usize>,
}

/// The canonical hash of a graph (spec §11.2 rule 6): the hex SHA-256 of
/// its JSON (every map ordered), over everything but what was deferred by
/// the clock. The same events and audit entries give the same hash.
pub fn graph_hash(g: &PartGraph) -> String {
    let mut canonical = g.clone();
    canonical.deferred.clear();
    canonical.measured.clear();
    // A solid's id is renumbered by a replay; its part key is not.
    if let Some(a) = canonical.as_built.as_mut() {
        a.solid = 0;
    }
    let bytes =
        serde_json::to_vec(&canonical).unwrap_or_else(|_| format!("{canonical:?}").into_bytes());
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every datum label the target names.
fn datum_labels(set: &TargetSet) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = set.datums.clone();
    for n in set.nodes.values() {
        for d in &n.placement {
            if let Reference::Datum(label) = &d.reference {
                out.insert(label.clone());
            }
        }
        for r in &n.relations {
            if let Relation::SymmetricAbout(Reference::Datum(label)) = r {
                out.insert(label.clone());
            }
        }
    }
    out
}

/// Assemble the graph of `ctx` on `model`, realised by `solid` (when one is
/// built), measuring each completed node within `budget`.
///
/// A completed node measured in `prev` is NOT measured again -- its status
/// and checks are carried -- when nothing it depends on moved: the same
/// target (hash), the same number of completions of the node, and the same
/// as-built solid by its fingerprint (`fingerprint`, measured from the exact
/// B-Rep). The nodes measured this step are listed in `measured`.
pub(crate) fn build_graph(
    ctx: &TargetContext,
    model: &BRepModel,
    solid: Option<u32>,
    budget: MeasureBudget,
    prev: Option<&PartGraph>,
    fingerprint: Option<SolidFingerprint>,
) -> PartGraph {
    let started = std::time::Instant::now();
    let mut measured_now: Vec<NodeId> = Vec::new();
    let unchanged = prev.filter(|p| {
        p.target_hash == ctx.hash && fingerprint.is_some() && p.fingerprint == fingerprint
    });
    let solid = solid.filter(|s| model.solids.get(*s).is_some());
    let labels = datum_labels(&ctx.set);
    let (frame, missing) = match solid {
        Some(s) => MeasureFrame::of_solid(model, s, labels.iter().map(String::as_str)),
        None => (MeasureFrame::default(), labels.iter().cloned().collect()),
    };
    let todo: Vec<String> = missing
        .iter()
        .map(|l| format!("datum {l} not designated yet"))
        .collect();

    let mut status: BTreeMap<NodeId, (NodeStatus, Vec<CheckResult>)> = BTreeMap::new();
    let mut deferred = Vec::new();
    for (id, node) in &ctx.set.nodes {
        if let Some((by, reason)) = ctx.waivers.get(id) {
            status.insert(
                id.clone(),
                (
                    NodeStatus::Waived {
                        by: by.clone(),
                        reason: reason.clone(),
                    },
                    Vec::new(),
                ),
            );
            continue;
        }
        if !ctx.set.completed.contains(id) {
            continue;
        }
        if let Some(p) = unchanged {
            let same_completions = p.completions.get(id) == ctx.completions.get(id);
            let carried = p.nodes.get(id).filter(|v| {
                matches!(
                    v.status,
                    NodeStatus::Verified
                        | NodeStatus::Deviates(_)
                        | NodeStatus::Failed(_)
                        | NodeStatus::Unconfirmed(_)
                        | NodeStatus::NotMeasured(_)
                )
            });
            if let (true, Some(v)) = (same_completions, carried) {
                status.insert(id.clone(), (v.status.clone(), v.checks.clone()));
                continue;
            }
        }
        let over_budget = match budget {
            MeasureBudget::PerStep(ms) => started.elapsed().as_millis() > ms,
            MeasureBudget::Full => false,
        };
        if over_budget {
            deferred.push(id.clone());
            status.insert(id.clone(), (NodeStatus::Built, Vec::new()));
            continue;
        }
        let measured = match solid {
            None => (
                NodeStatus::Failed("no part has been built for it".to_string()),
                Vec::new(),
            ),
            Some(s) => match measure_node(model, s, node, &frame) {
                NodeMeasurement::Found { checks } => {
                    let out: Vec<CheckResult> =
                        checks.iter().filter(|c| !c.within).cloned().collect();
                    if out.is_empty() {
                        (NodeStatus::Verified, checks)
                    } else {
                        (NodeStatus::Deviates(out), checks)
                    }
                }
                NodeMeasurement::NotFound => (
                    NodeStatus::Failed("not found where the target places it".to_string()),
                    Vec::new(),
                ),
                NodeMeasurement::Ambiguous { reason: why } => {
                    (NodeStatus::Unconfirmed(why), Vec::new())
                }
                NodeMeasurement::NotMeasurable { reason: why } => {
                    (NodeStatus::NotMeasured(why), Vec::new())
                }
            },
        };
        measured_now.push(id.clone());
        status.insert(id.clone(), measured);
    }
    let settled = |s: Option<&(NodeStatus, Vec<CheckResult>)>| {
        matches!(
            s.map(|(st, _)| st),
            Some(NodeStatus::Verified | NodeStatus::Waived { .. })
        )
    };
    let mut nodes = BTreeMap::new();
    for (id, node) in &ctx.set.nodes {
        let deps: Vec<NodeId> = depends_on(node).into_iter().collect();
        let (st, checks) = match status.get(id) {
            Some(s) => s.clone(),
            None => {
                let building =
                    ctx.set.tagged.contains_key(id) || ctx.tagged_here.as_ref() == Some(id);
                let st = if building {
                    NodeStatus::Building
                } else if deps.iter().all(|d| settled(status.get(d))) {
                    NodeStatus::Ready
                } else {
                    NodeStatus::Planned
                };
                (st, Vec::new())
            }
        };
        nodes.insert(
            id.clone(),
            NodeView {
                name: node.name.clone(),
                kind: node.kind.clone(),
                status: st,
                checks,
                depends_on: deps,
                parameters: node.parameters.clone(),
                placement: node.placement.clone(),
                intent: node.intent.clone(),
            },
        );
    }
    let unplanned = match solid {
        Some(s) => {
            let all: Vec<&TargetNode> = ctx.set.nodes.values().collect();
            unplanned_features(model, s, &all, &frame)
        }
        None => Vec::new(),
    };
    let mut progress = Progress {
        total: nodes.len(),
        ..Progress::default()
    };
    for (id, n) in &nodes {
        match &n.status {
            NodeStatus::Verified => progress.verified += 1,
            NodeStatus::Building => progress.building += 1,
            NodeStatus::Deviates(_) => progress.deviates += 1,
            NodeStatus::Failed(_) => progress.failed += 1,
            NodeStatus::Waived { .. } => progress.waived += 1,
            NodeStatus::Ready => progress.ready.push(id.clone()),
            _ => {}
        }
    }
    let complete = progress.total > 0
        && progress.verified + progress.waived == progress.total
        && unplanned.is_empty();
    let as_built = solid.map(|s| AsBuilt {
        solid: s,
        part_key: part_key(&ctx.scope, model, s),
    });
    PartGraph {
        graph: ctx.graph.clone(),
        target_hash: ctx.hash.clone(),
        approved: ctx.approved,
        certificate: ctx.certificate.clone(),
        nodes,
        unplanned,
        todo,
        progress,
        complete,
        as_built,
        deferred,
        measured: measured_now,
        fingerprint,
        completions: ctx.completions.clone(),
    }
}

/// A measured or toleranced value as a drawing writes it: at most four
/// decimals, no trailing zeros (8.200000000000001 reads 8.2).
fn num(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn status_word(s: &NodeStatus) -> String {
    match s {
        NodeStatus::Deviates(checks) => format!(
            "deviates: {}",
            checks
                .iter()
                .map(|c| {
                    let band = match (c.lower, c.upper) {
                        (Some(lo), Some(hi)) => format!(" (allowed {} to {})", num(lo), num(hi)),
                        _ => String::new(),
                    };
                    match c.measured {
                        Some(m) => format!("{} {} vs {}{band}", c.check, num(m), num(c.nominal)),
                        None => format!("{} not measured vs {}{band}", c.check, num(c.nominal)),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        NodeStatus::Failed(why) => format!("fails: {why}"),
        NodeStatus::Unconfirmed(why) => format!("is unconfirmed: {why}"),
        _ => String::new(),
    }
}

/// The delta from `prev` to `now`: the nodes whose status changed (with
/// their checks), at most `max_lines` of them (`omitted` counts the rest),
/// the progress, what is ready, unplanned and still to do. Its `alert` comes
/// first when a node newly deviates, fails or is unconfirmed, or new
/// unplanned geometry appears.
pub fn delta(prev: Option<&PartGraph>, now: &PartGraph, max_lines: usize) -> Value {
    let changed: Vec<(&NodeId, &NodeView)> = now
        .nodes
        .iter()
        .filter(|(id, n)| prev.and_then(|p| p.nodes.get(*id)).map(|p| &p.status) != Some(&n.status))
        .collect();
    let mut alerts: Vec<String> = changed
        .iter()
        .filter(|(_, n)| {
            matches!(
                n.status,
                NodeStatus::Deviates(_) | NodeStatus::Failed(_) | NodeStatus::Unconfirmed(_)
            )
        })
        .map(|(id, n)| format!("{id} {} {}", n.name, status_word(&n.status)))
        .collect();
    let new_unplanned: Vec<&String> = now
        .unplanned
        .iter()
        .filter(|u| prev.map_or(true, |p| !p.unplanned.contains(u)))
        .collect();
    alerts.extend(new_unplanned.iter().map(|u| (*u).clone()));
    let lines: Vec<Value> = changed
        .iter()
        .take(max_lines)
        .map(
            |(id, n)| json!({ "node": id, "name": n.name, "status": n.status, "checks": n.checks }),
        )
        .collect();
    let mut out = json!({
        "graph": now.graph,
        "changed": lines,
        "progress": now.progress,
        "measured": now.measured,
        "ready": now.progress.ready,
        "unplanned": now.unplanned,
        "todo": now.todo,
        "complete": now.complete,
        "approved": now.approved,
    });
    if let Value::Object(map) = &mut out {
        if !alerts.is_empty() {
            map.insert("alert".to_string(), json!(alerts.join("; ")));
        }
        if changed.len() > max_lines {
            map.insert("omitted".to_string(), json!(changed.len() - max_lines));
        }
        if !now.deferred.is_empty() {
            map.insert("deferred".to_string(), json!(now.deferred));
        }
    }
    out
}

/// Insert the part-graph delta into a geometry result (`certified_response`),
/// when the request acts on a targeted part. The result's own solid is the
/// as-built solid of a call made for a node; otherwise the latest tagged
/// solid. `op_ms` is the operation's own time (the measurement budget).
pub(crate) fn attach_delta(
    state: &AppState,
    model: &mut BRepModel,
    solid_id: u32,
    op_ms: u128,
    map: &mut serde_json::Map<String, Value>,
) {
    let Ok(ctx) = PART_GRAPH_SCOPE.try_with(Arc::clone) else {
        return;
    };
    // The part as built: the earliest solid made for the graph that is still
    // there; when none is (this call made the stock, or a boolean consumed
    // the stock and kept its identity in this result), this call's own
    // result, when it was made for a node.
    let solid = pick_as_built(&ctx, model).or(ctx.tagged_here.as_ref().map(|_| solid_id));
    let budget = MeasureBudget::PerStep(
        MEASURE_BUDGET_MIN_MS.max((op_ms as f64 * MEASURE_BUDGET_SHARE) as u128),
    );
    let prev = state.part_graph_prev.get(&ctx.graph).map(|p| p.clone());
    let fingerprint = solid.map(|s| solid_fingerprint(model, s));
    let g = build_graph(&ctx, model, solid, budget, prev.as_ref(), fingerprint);
    let d = delta(prev.as_ref(), &g, DELTA_MAX_LINES);
    state.part_graph_prev.insert(ctx.graph.clone(), g);
    map.insert("part_graph".to_string(), d);
}

// ── Routes (Task 6) ─────────────────────────────────────────────────────

fn body<T>(b: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    b.map(|Json(v)| v)
        .map_err(|e| ApiError::new(ErrorCode::InvalidParameter, e.body_text()))
}

fn record(state: &AppState, kind: &'static str, params: Value) -> Result<(), ApiError> {
    state
        .timeline_recorder
        .record(RecordedOperation::new(kind).with_parameters(params))
        .map_err(|e| {
            ApiError::new(
                ErrorCode::RecordingFailed,
                format!("the {kind} event could not be recorded: {e}"),
            )
        })
}

/// The target of `graph` as the history states it now (after this request's
/// record landed).
async fn current(
    state: &AppState,
    graph: &GraphRef,
    scope: &str,
) -> Result<(Option<TargetContext>, Vec<TimelineEvent>), ApiError> {
    let events = history(state).await?;
    let set = project_targets(&events).remove(graph);
    let ctx = set.map(|s| context_of(state, graph.clone(), s, &events, scope.to_string()));
    Ok((ctx, events))
}

/// A kernel value as JSON, or a typed error: `json!` would panic on a value
/// its writer refuses (2026-12-14: three `TargetIssue` variants could not be
/// written, and the declare answer took the server down with them).
fn wire<T: serde::Serialize>(what: &str, v: &T) -> Result<Value, ApiError> {
    serde_json::to_value(v)
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("{what} serialization: {e}")))
}

fn answer(ctx: &TargetContext) -> Result<Value, ApiError> {
    Ok(json!({
        "graph": wire("graph", &ctx.graph)?,
        "target_hash": ctx.hash,
        "certificate": wire("certificate", &ctx.certificate)?,
        "freedoms": freedoms_in_words(ctx),
        "approved": ctx.approved,
    }))
}

fn freedoms_in_words(ctx: &TargetContext) -> Vec<String> {
    ctx.certificate
        .freedoms
        .iter()
        .flat_map(|f| {
            let name = ctx
                .set
                .nodes
                .get(&f.node)
                .map(|n| n.name.clone())
                .unwrap_or_default();
            freedom_words(f, &name)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub struct DeclareRequest {
    pub nodes: Vec<TargetNode>,
    #[serde(default)]
    pub datums: Vec<String>,
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `POST /api/part-graph/target/declare` -- declare target nodes (and
/// datums). Refused, typed, when it lists an id twice or names an id the
/// target has already (a change is an amendment).
pub async fn declare(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: Result<Json<DeclareRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let req = body(req)?;
    if req.nodes.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "a declare names at least one node",
        ));
    }
    let events = history(&state).await?;
    let targets = project_targets(&events);
    let (graph, _, scope) = require_graph(&state, &headers, req.solid_id, &targets).await?;
    let mut seen = BTreeSet::new();
    for n in &req.nodes {
        if !seen.insert(&n.id) {
            return Err(ApiError::new(
                ErrorCode::TargetDeclareRefused,
                format!(
                    "{} is listed twice in this declare; each node is declared once",
                    n.id
                ),
            )
            .with_details(json!({ "node": n.id })));
        }
        if targets
            .get(&graph)
            .is_some_and(|s| s.nodes.contains_key(&n.id))
        {
            return Err(ApiError::new(
                ErrorCode::TargetDeclareRefused,
                format!(
                    "{} is a node of the target already: change it with an amendment \
                     (POST /api/part-graph/target/amend) and its reason",
                    n.id
                ),
            )
            .with_details(json!({ "node": n.id })));
        }
    }
    record(
        &state,
        TARGET_DECLARE,
        json!({ "graph": graph, "nodes": req.nodes, "datums": req.datums }),
    )?;
    let (ctx, _) = current(&state, &graph, &scope).await?;
    let ctx = ctx.ok_or_else(|| {
        ApiError::new(
            ErrorCode::Internal,
            "the declare was recorded but does not project",
        )
    })?;
    Ok(Json(answer(&ctx)?))
}

#[derive(Debug, Deserialize)]
pub struct AmendRequest {
    pub node: TargetNode,
    pub reason: String,
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `POST /api/part-graph/target/amend` -- replace (or add) one node, with
/// the reason. It changes the target hash, so an approval of the old target
/// no longer counts.
pub async fn amend(
    State(state): State<AppState>,
    headers: HeaderMap,
    req: Result<Json<AmendRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let req = body(req)?;
    if req.reason.trim().is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidParameter,
            "an amendment carries its reason",
        ));
    }
    let events = history(&state).await?;
    let targets = project_targets(&events);
    let (graph, _, scope) = require_graph(&state, &headers, req.solid_id, &targets).await?;
    if !targets.contains_key(&graph) {
        return Err(ApiError::new(
            ErrorCode::TargetDeclareRefused,
            "this part has no target to amend: declare it first",
        ));
    }
    record(
        &state,
        TARGET_AMEND,
        json!({ "graph": graph, "node": req.node, "reason": req.reason.trim() }),
    )?;
    let (ctx, _) = current(&state, &graph, &scope).await?;
    let ctx =
        ctx.ok_or_else(|| ApiError::new(ErrorCode::Internal, "the target does not project"))?;
    Ok(Json(answer(&ctx)?))
}

#[derive(Debug, Deserialize)]
pub struct CompleteRequest {
    pub node: NodeId,
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `POST /api/part-graph/node/complete` -- end a node's build (D5): its
/// geometry is measured now, and the answer is the graph's delta.
pub async fn complete(
    State(state): State<AppState>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    req: Result<Json<CompleteRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let req = body(req)?;
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let events = history(&state).await?;
    let mut targets = project_targets(&events);
    let (graph, model, scope) = require_graph(&state, &headers, req.solid_id, &targets).await?;
    let before = targets
        .remove(&graph)
        .map(|s| context_of(&state, graph.clone(), s, &events, scope.clone()));
    decide(
        &state,
        &principal,
        DrawingAction::CompleteTargetNode,
        &resource_of(&graph),
        &facts(before.as_ref(), Some(&req.node)),
    )
    .map_err(|e| with_more(e, json!({ "node": req.node })))?;
    // The completion names the part it was measured on by its PERSISTENT
    // id: after a restart the model is a replay whose solid ids may differ,
    // and the graph finds the part again by this id.
    let as_built_pid = {
        let m = model.read().await;
        before
            .as_ref()
            .and_then(|c| pick_as_built(c, &m))
            .and_then(|s| m.solid_pid(s))
            .map(|p| format!("{:032x}", p.0))
    };
    record(
        &state,
        NODE_COMPLETE,
        json!({ "graph": graph, "node": req.node, "as_built": as_built_pid }),
    )?;
    let (ctx, _) = current(&state, &graph, &scope).await?;
    let ctx =
        ctx.ok_or_else(|| ApiError::new(ErrorCode::Internal, "the target does not project"))?;
    let prev = state.part_graph_prev.get(&graph).map(|p| p.clone());
    let g = {
        let mut m = model.write().await;
        let solid = pick_as_built(&ctx, &m);
        let fingerprint = solid.map(|s| solid_fingerprint(&mut m, s));
        build_graph(
            &ctx,
            &m,
            solid,
            MeasureBudget::Full,
            prev.as_ref(),
            fingerprint,
        )
    };
    let d = delta(prev.as_ref(), &g, DELTA_MAX_LINES);
    state.part_graph_prev.insert(graph.clone(), g);
    Ok(Json(
        json!({ "graph": graph, "node": req.node, "part_graph": d }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct GraphQuery {
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `GET /api/part-graph` -- the whole graph, with its `graph_hash`.
pub async fn get_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<GraphQuery>,
) -> Result<Json<Value>, ApiError> {
    let events = history(&state).await?;
    let mut targets = project_targets(&events);
    let (graph, model, scope) = require_graph(&state, &headers, q.solid_id, &targets).await?;
    let set = targets.remove(&graph).ok_or_else(|| {
        ApiError::new(
            ErrorCode::TargetDeclareRefused,
            "this part has no target: declare one (POST /api/part-graph/target/declare)",
        )
    })?;
    let ctx = context_of(&state, graph, set, &events, scope);
    let g = {
        let m = model.read().await;
        build_graph(
            &ctx,
            &m,
            pick_as_built(&ctx, &m),
            MeasureBudget::Full,
            None,
            None,
        )
    };
    let hash = graph_hash(&g);
    let mut v = serde_json::to_value(&g)
        .map_err(|e| ApiError::new(ErrorCode::Internal, format!("graph serialization: {e}")))?;
    if let Value::Object(map) = &mut v {
        map.insert("graph_hash".to_string(), json!(hash));
        map.insert("freedoms".to_string(), json!(freedoms_in_words(&ctx)));
    }
    Ok(Json(v))
}

#[derive(Debug, Deserialize)]
pub struct ApproveRequest {
    pub target_hash: String,
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `POST /api/part-graph/target/approve` -- a person, logged in, approves
/// the target as it is (its hash). Written to the audit log.
pub async fn approve(
    State(state): State<AppState>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    req: Result<Json<ApproveRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let req = body(req)?;
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let events = history(&state).await?;
    let mut targets = project_targets(&events);
    let (graph, _, scope) = require_graph(&state, &headers, req.solid_id, &targets).await?;
    let set = targets.remove(&graph).ok_or_else(|| {
        ApiError::new(
            ErrorCode::TargetDeclareRefused,
            "this part has no target to approve",
        )
    })?;
    let ctx = context_of(&state, graph.clone(), set, &events, scope);
    let mut f = facts(Some(&ctx), None);
    f.logged_in = policy::logged_in(auth.as_deref());
    f.hash_is_current = req.target_hash == ctx.hash;
    decide(
        &state,
        &principal,
        DrawingAction::ApproveTarget,
        &resource_of(&graph),
        &f,
    )
    .map_err(|e| match wire("issues", &ctx.certificate.issues) {
        Ok(issues) => with_more(
            e,
            json!({
                "current_hash": ctx.hash,
                "freedoms": freedoms_in_words(&ctx),
                "issues": issues,
            }),
        ),
        // The refusal stands without them: the person is still told why.
        Err(_) => with_more(
            e,
            json!({
                "current_hash": ctx.hash,
                "freedoms": freedoms_in_words(&ctx),
            }),
        ),
    })?;
    state
        .audit_log
        .append(
            APPROVE_KIND,
            json!({ "graph": graph, "target_hash": ctx.hash, "by": principal.user_id }),
        )
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the approval was not recorded: {e}"),
            )
        })?;
    Ok(Json(
        json!({ "graph": graph, "target_hash": ctx.hash, "approved": true, "by": principal.user_id }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct WaiveRequest {
    pub node: NodeId,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub solid_id: Option<u32>,
}

/// `POST /api/part-graph/target/waive` -- a person, logged in, waives one
/// node with the reason; bound to the node as it is.
pub async fn waive(
    State(state): State<AppState>,
    auth: Option<Extension<AuthInfo>>,
    headers: HeaderMap,
    req: Result<Json<WaiveRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let req = body(req)?;
    let principal = Principal::of_request(auth.as_deref(), &headers);
    let events = history(&state).await?;
    let mut targets = project_targets(&events);
    let (graph, _, scope) = require_graph(&state, &headers, req.solid_id, &targets).await?;
    let ctx = targets
        .remove(&graph)
        .map(|s| context_of(&state, graph.clone(), s, &events, scope));
    let mut f = facts(ctx.as_ref(), Some(&req.node));
    f.logged_in = policy::logged_in(auth.as_deref());
    f.has_reason = !req.reason.trim().is_empty();
    decide(
        &state,
        &principal,
        DrawingAction::WaiveTargetNode,
        &resource_of(&graph),
        &f,
    )
    .map_err(|e| with_more(e, json!({ "node": req.node })))?;
    let node_hash = ctx
        .as_ref()
        .and_then(|c| c.set.nodes.get(&req.node))
        .map(node_hash)
        .unwrap_or_default();
    state
        .audit_log
        .append(
            WAIVE_KIND,
            json!({
                "graph": graph,
                "node": req.node,
                "node_hash": node_hash,
                "reason": req.reason.trim(),
                "by": principal.user_id,
            }),
        )
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the waiver was not recorded: {e}"),
            )
        })?;
    Ok(Json(
        json!({ "graph": graph, "node": req.node, "waived": true, "by": principal.user_id }),
    ))
}

// ── History rewrites (audit B3) ─────────────────────────────────────────

/// Decide a truncate or clear of `branch` that cuts its history from
/// `cut_index` on: a person's act, and never one that drops a target event.
pub(crate) async fn decide_history_rewrite(
    state: &AppState,
    principal: &Principal,
    action: DrawingAction,
    branch: &BranchId,
    cut_index: usize,
) -> Result<(), ApiError> {
    let dropped = {
        let timeline = state.timeline.read().await;
        let mut all = timeline
            .get_branch_events(branch, None, None)
            .unwrap_or_default();
        all.sort_by_key(|e| e.sequence_number);
        all.into_iter().skip(cut_index).any(|e| match &e.operation {
            Operation::Generic { command_type, .. } => is_part_graph_kind(command_type),
            _ => false,
        })
    };
    decide(
        state,
        principal,
        action,
        &Resource::History(branch.to_string()),
        &HistoryFacts {
            drops_target_events: dropped,
            on_main: *branch == BranchId::main(),
        },
    )
    .map(|_| ())
}

// ── An undone target is never discarded by a new step ──────────────────

/// Refuse a new step on the recording branch while its undone tail holds a
/// part's target (`target.*`, `node.complete`): the step would discard the
/// tail for good. The same Cedar refusal a truncate dropping a target gets
/// (`part_graph.history_keeps_target`). The timeline refuses such an append
/// too (`Timeline::redo_tail_holds_target`); this guard runs BEFORE the
/// kernel op, so the model never holds a change its history refuses.
pub(crate) async fn undone_target_guard(
    state: &AppState,
    principal: &Principal,
) -> Result<(), ApiError> {
    let branch = state.timeline_recorder.branch_id();
    let holds = state
        .timeline
        .read()
        .await
        .redo_tail_holds_target(&branch)
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the undone steps could not be read, so nothing is changed: {e}"),
            )
        })?;
    if !holds {
        return Ok(());
    }
    decide(
        state,
        principal,
        DrawingAction::TruncateHistory,
        &Resource::History(branch.to_string()),
        &HistoryFacts {
            drops_target_events: true,
            on_main: branch == BranchId::main(),
        },
    )
    .map(|_| ())
    .map_err(|e| {
        with_more(
            e,
            json!({ "undone_target": true, "hint": "redo the undone steps, or make the new step on a branch" }),
        )
    })
}

// ── The WebSocket lanes (audit G5) ─────────────────────────────────────

/// Why a WebSocket geometry mutation is refused, when it is: the lane acts
/// on the open document's model and carries no node, so on a document whose
/// part has an approved target it would build geometry no node accounts
/// for. `(error_code, message)` naming the REST route that carries the node.
pub(crate) async fn ws_geometry_refusal(state: &AppState) -> Option<(String, String)> {
    if let Ok(true) = state
        .timeline
        .read()
        .await
        .redo_tail_holds_target(&state.timeline_recorder.branch_id())
    {
        return Some((
            "PART_GRAPH_UNDONE_TARGET".to_string(),
            "undone steps hold a part's target; a new step would delete them for good: redo \
             them, or make the new step on a branch"
                .to_string(),
        ));
    }
    let events = match history(state).await {
        Ok(e) => e,
        Err(e) => {
            return Some((
                "PART_GRAPH_UNREADABLE".to_string(),
                format!(
                    "the document's targets could not be read, so no geometry is changed: {}",
                    e.error
                ),
            ))
        }
    };
    let prefix = format!("doc:{}/", state.active_document.read().await);
    let targeted = project_targets(&events)
        .into_iter()
        .filter(|(g, _)| g.kind == GraphKind::Part && g.key.starts_with(&prefix))
        .any(|(g, set)| {
            approved_hash(state, &g).as_deref() == Some(target_hash(&set.nodes).as_str())
        });
    targeted.then(|| {
        (
            "PART_GRAPH_NODE_REQUIRED".to_string(),
            "a part of this document has an approved target, and the WebSocket lane cannot say \
             which node a change builds: build it over REST with the node named \
             (X-Roshera-Node; the MCP part_node_begin), e.g. POST /api/geometry/box"
                .to_string(),
        )
    })
}
