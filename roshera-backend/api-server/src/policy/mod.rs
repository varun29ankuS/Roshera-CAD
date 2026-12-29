//! Cedar policy for drawing changes: authority and standards, decided before
//! the kernel's candidate is committed.
//!
//! Spec 2026-11-30 drawing-agent-toolkit, sections 4 and 4b. Every mutating
//! drawing route the MCP drawing tools call
//!
//! 1. builds its candidate (the sheet or the plan as it would be after the
//!    change) with the logic it always had;
//! 2. derives the FACTS of that candidate from the kernel -- the sheet
//!    certificate's `sound` / `complete` before and after, the layout check's
//!    redundant-dimension count, whether the plan moves a value -- never from
//!    the caller;
//! 3. asks [`PolicyEngine::authorize`] whether this principal may make this
//!    change on these facts;
//! 4. commits, or refuses with [`ErrorCode::PolicyDenied`] naming the policy
//!    ids that refused it (nothing changed; the refusal itself is recorded
//!    on the document's timeline as a `policy.denied` event naming the
//!    principal and the policy ids);
//! 5. records the decision on the timeline event it already records
//!    ([`PolicyDecision::stamp`], facet `roshera.policy`).
//!
//! A value change (`set_dimension`, `mould`) an agent may not make without a
//! person opens an approval request instead of a dead end
//! ([`approvals`]): the person approves it in the app, the agent retries
//! with its id, and every step is a timeline event.
//!
//! ## The files
//!
//! - `drawing.cedarschema` -- principals (Human, Agent), resources (Sheet,
//!   Dimension), one action per mutating route, each action's context;
//! - `policies/authority.cedar` -- who may do what;
//! - `policies/standards/*.cedar` -- drafting standards, each rule with an
//!   `@id` and the `@clause` it encodes.
//!
//! They are compiled into the binary (`include_str!`), parsed once, and
//! validated against the schema in strict mode. A file that does not parse
//! or validate fails CLOSED: every drawing change is refused with the reason
//! (never authorized without its policy).
//!
//! ## Principals: the identity the server already has
//!
//! No second identity system. [`Principal::of_request`] reads the two signals
//! every other agent rule here reads: the credential's minted
//! `PrincipalKind` (`AuthInfo.principal`) and the `X-Roshera-Agent` header
//! (agent author layer, intent posture, rate limiter). A caller is a
//! **Human** only when its credential was minted for a person AND it sends
//! no agent header; the header can only ever make a caller an agent, never a
//! person; an `Unspecified` credential kind is not a person
//! (`session_manager::PrincipalKind`'s own rule) and gets an agent's rights.
//! Under `ROSHERA_DEV_INSECURE` a request with a valid credential is that
//! credential's principal; one with none, or with one the server rejected,
//! carries the anonymous dev credential, minted Human, so for it the header
//! is the only distinction -- the same self-declared claim the rest of the
//! agent rules rest on.
//!
//! A person's SIGNATURE needs more than the kind: a verified login session
//! ([`logged_in`], carried on [`Principal::logged_in`]). A person's value
//! change, part edit, standards waiver, sheet approval and approval of a
//! change read it (rules audit B4/B5, 2026-12-08; decision (a), 2026-12-08):
//! an API key -- even one minted for a person -- is a script, and the dev
//! bypass credential is nobody's login. And a
//! credential mints only its own kind or a narrower one
//! (`handlers::auth::provision_api_key_handler`): only a person signed in
//! makes a person's key.

pub mod approvals;
pub mod sheet;

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::OnceLock;

use axum::http::HeaderMap;
use cedar_policy::{
    Authorizer, Context, Decision, Entities, EntityId, EntityTypeName, EntityUid, PolicyId,
    PolicySet, Request, Schema, ValidationMode, Validator,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use session_manager::PrincipalKind;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use geometry_engine::operations::recorder::RecordedOperation;

use crate::auth_middleware::AuthInfo;
use crate::error_catalog::{ApiError, ErrorCode};

/// The Cedar schema every policy and request is checked against.
const SCHEMA_SRC: &str = include_str!("drawing.cedarschema");

/// Every policy file, with the path it is cited by.
const POLICY_FILES: &[(&str, &str)] = &[
    (
        "policies/authority.cedar",
        include_str!("policies/authority.cedar"),
    ),
    (
        "policies/standards/dimension_once.cedar",
        include_str!("policies/standards/dimension_once.cedar"),
    ),
    (
        "policies/part_graph.cedar",
        include_str!("policies/part_graph.cedar"),
    ),
    (
        "policies/release.cedar",
        include_str!("policies/release.cedar"),
    ),
    ("policies/gdt.cedar", include_str!("policies/gdt.cedar")),
];

/// The timeline facet a decision is recorded under.
pub const POLICY_FACET: &str = "roshera.policy";

/// The Cedar namespace of every entity type and action.
const NAMESPACE: &str = "Roshera";

/// One rule as it is cited: its id, the file it is in, and -- for a
/// standards rule -- the clause it encodes.
#[derive(Debug, Clone, Serialize)]
pub struct RuleCitation {
    pub id: String,
    pub file: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// The parsed, validated policy: the schema, the policy set (every policy
/// re-identified by its `@id`), each rule's citation, and the digest of the
/// texts it was built from.
pub struct PolicyEngine {
    schema: Schema,
    policies: PolicySet,
    rules: BTreeMap<String, RuleCitation>,
    digest: String,
}

/// SHA-256 (lower-case hex) over the schema and every policy file, each
/// preceded by its path: the identity of the rule bundle a decision was made
/// under. Every decision carries it (`bundle_digest`), and so does every
/// timeline event that records one, so an edited rule shows in the audit
/// trail as a different digest.
pub fn bundle_digest(schema: &str, files: &[(&str, &str)]) -> String {
    let mut h = Sha256::new();
    h.update(b"drawing.cedarschema\n");
    h.update(schema.as_bytes());
    for (path, text) in files {
        h.update(b"\n");
        h.update(path.as_bytes());
        h.update(b"\n");
        h.update(text.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse and validate the shipped files. `Err` names what is wrong; it is
/// never papered over with a partial policy.
fn load() -> Result<PolicyEngine, String> {
    load_from(SCHEMA_SRC, POLICY_FILES)
}

/// Parse and validate `files` against `schema_src`: the shipped bundle, or
/// the shipped bundle with an installation's rules beside it (the seam the
/// installation options -- a draft-export permit, an Explore-mode history
/// permit -- are proven through).
fn load_from(
    schema_src: &str,
    files: &[(&'static str, &'static str)],
) -> Result<PolicyEngine, String> {
    let (schema, warnings) = Schema::from_cedarschema_str(schema_src)
        .map_err(|e| format!("drawing.cedarschema does not parse: {e}"))?;
    for w in warnings {
        tracing::warn!(target: "policy", "drawing.cedarschema: {w}");
    }
    let mut policies = PolicySet::new();
    let mut rules = BTreeMap::new();
    for (file, src) in files {
        let parsed = PolicySet::from_str(src).map_err(|e| format!("{file} does not parse: {e}"))?;
        for policy in parsed.policies() {
            let id = policy
                .annotation("id")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("a policy in {file} has no @id annotation"))?
                .to_string();
            if rules.contains_key(&id) {
                return Err(format!("policy id {id} is declared twice ({file})"));
            }
            rules.insert(
                id.clone(),
                RuleCitation {
                    id: id.clone(),
                    file,
                    clause: policy.annotation("clause").map(str::to_string),
                    summary: policy.annotation("summary").map(str::to_string),
                },
            );
            policies
                .add(policy.new_id(PolicyId::new(&id)))
                .map_err(|e| format!("policy {id} ({file}) cannot be added: {e}"))?;
        }
    }
    let result = Validator::new(schema.clone()).validate(&policies, ValidationMode::Strict);
    if !result.validation_passed() {
        return Err(format!(
            "the policies do not validate against drawing.cedarschema: {result}"
        ));
    }
    Ok(PolicyEngine {
        schema,
        policies,
        rules,
        digest: bundle_digest(schema_src, files),
    })
}

static ENGINE: OnceLock<Result<PolicyEngine, String>> = OnceLock::new();

/// The process's policy engine, loaded once. A load failure is a typed
/// refusal of every drawing change (fail closed), never an open door.
pub fn engine() -> Result<&'static PolicyEngine, ApiError> {
    match ENGINE.get_or_init(load) {
        Ok(engine) => Ok(engine),
        Err(reason) => Err(ApiError::new(
            ErrorCode::PolicyDenied,
            format!("the drawing policy could not be loaded, so no drawing change is authorized: {reason}"),
        )
        .with_details(json!({ "gate": "policy_unavailable", "reason": reason }))),
    }
}

// ── Principals ─────────────────────────────────────────────────────────

/// Human or agent, as the Cedar schema names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalType {
    Human,
    Agent,
}

/// Who is asking, and on what evidence.
#[derive(Debug, Clone, Serialize)]
pub struct Principal {
    pub kind: PrincipalType,
    /// The verified credential's user id (`dev-insecure` under the dev
    /// bypass).
    pub user_id: String,
    /// The agent's name, from its credential's model or its header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Why this kind: `credential_human`, `credential_agent`,
    /// `agent_header` or `credential_kind_unknown`.
    pub basis: &'static str,
    /// The credential is a verified login session ([`logged_in`]): not an
    /// API key (a script, even one minted for a person), not the dev bypass
    /// credential. A person's acts that sign or change the part need it.
    pub logged_in: bool,
    /// Under `ROSHERA_DEV_INSECURE`: the credential the request sent that the
    /// server rejected (scheme and why, never the secret), for which it is
    /// the anonymous dev user ([`AuthInfo::rejected_credential`]). A refusal
    /// says so, so a person whose login lapsed is not left guessing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected_credential: Option<String>,
}

impl Principal {
    /// Whether this principal is a person at a login session: the one
    /// principal whose act is a person's signature (a waiver, an approval,
    /// a confirmation).
    pub fn is_signing_person(&self) -> bool {
        self.kind == PrincipalType::Human && self.logged_in
    }

    /// What a refusal adds when dev mode made this request the anonymous dev
    /// user because the credential it sent was rejected -- or a person whose
    /// login lapsed is refused a signature with no word of why. Every policy
    /// refusal carries it (`PolicyDecision::into_result`, the part graph's).
    pub fn rejected_credential_note(&self) -> Option<String> {
        self.rejected_credential.as_deref().map(|rejected| {
            format!(
                ". The credential this request sent ({rejected}) was rejected, so it was \
                 treated as the anonymous dev user (ROSHERA_DEV_INSECURE), who is not signed \
                 in: sign in again and retry"
            )
        })
    }

    /// Whether this principal is an agent: the one definition every gate
    /// that treats agents differently reads (audit C7) -- the intent gate,
    /// the gate-6 verification ledger, the timeline author, the GD&T and
    /// export escapes. An agent credential is an agent with or without the
    /// `X-Roshera-Agent` header; the header makes any caller an agent.
    pub fn is_agent(&self) -> bool {
        self.kind == PrincipalType::Agent
    }

    /// The name a record signs this principal with: a person by their user
    /// id; an agent by its name and its kind (`Claude (agent)`), so a
    /// record never passes an agent off as a person.
    pub fn signature(&self) -> String {
        match (self.kind, &self.agent) {
            (PrincipalType::Human, _) => self.user_id.clone(),
            (PrincipalType::Agent, Some(name)) => format!("{name} (agent)"),
            (PrincipalType::Agent, None) => format!("{} (agent)", self.user_id),
        }
    }

    /// Derive the principal from the identity the server already has: the
    /// verified credential's minted kind and the `X-Roshera-Agent` header.
    /// See the module doc for the rule.
    pub fn of_request(auth: Option<&AuthInfo>, headers: &HeaderMap) -> Self {
        let logged_in = logged_in(auth);
        let rejected_credential = auth.and_then(|a| a.rejected_credential.clone());
        let header_agent = headers
            .get("x-roshera-agent")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let user_id = auth
            .map(|a| a.user_id.clone())
            .unwrap_or_else(|| "unauthenticated".to_string());
        let minted = auth.map(|a| &a.principal);
        match (minted, header_agent) {
            (Some(PrincipalKind::Agent { model }), header) => Principal {
                kind: PrincipalType::Agent,
                user_id,
                agent: Some(header.unwrap_or_else(|| model.clone())),
                basis: "credential_agent",
                logged_in,
                rejected_credential,
            },
            (_, Some(name)) => Principal {
                kind: PrincipalType::Agent,
                user_id,
                agent: Some(name),
                basis: "agent_header",
                logged_in,
                rejected_credential,
            },
            (Some(PrincipalKind::Human), None) => Principal {
                kind: PrincipalType::Human,
                user_id,
                agent: None,
                basis: "credential_human",
                logged_in,
                rejected_credential,
            },
            (Some(PrincipalKind::Unspecified) | None, None) => Principal {
                kind: PrincipalType::Agent,
                user_id,
                agent: None,
                basis: "credential_kind_unknown",
                logged_in,
                rejected_credential,
            },
        }
    }

    /// The Cedar entity id: the agent's name for an agent, the user id for
    /// a person.
    fn entity_id(&self) -> String {
        match (&self.kind, &self.agent) {
            (PrincipalType::Agent, Some(name)) => name.clone(),
            _ => self.user_id.clone(),
        }
    }

    fn uid(&self) -> Result<EntityUid, ApiError> {
        let ty = match self.kind {
            PrincipalType::Human => "Human",
            PrincipalType::Agent => "Agent",
        };
        entity_uid(ty, &self.entity_id())
    }
}

// ── Actions and resources ──────────────────────────────────────────────

/// One action per mutating drawing route (the schema's actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingAction {
    /// `POST /api/drawings/{id}/dimensions/{dim}` -- the part's value.
    SetDimension,
    /// `PATCH /api/drawings/{id}/dimensions/{dim}`.
    AnnotateDimension,
    /// `PATCH /api/drawings/{id}/projection`.
    SetProjection,
    /// `PATCH /api/drawings/{id}/sheet`.
    SetSheet,
    /// `PATCH/DELETE /api/drawings/{id}/scheme` -- what the sheet's locations
    /// are measured from.
    SetScheme,
    /// `POST /api/drawings/{id}/layout`.
    Layout,
    /// `PATCH /api/drawings/{id}/rename`.
    Rename,
    /// `PATCH /api/drawings/{id}/title-block`.
    SetTitleBlock,
    /// `POST /api/approvals`.
    CreateApproval,
    /// `POST /api/timeline/mould` -- a recorded parameter of the part.
    Mould,
    /// `POST /api/parts/{id}/drawing`, `POST /api/parts/uuid/{uuid}/drawing`
    /// (the MCP `make_drawing`), `POST /api/drawings` (an empty sheet).
    MakeDrawing,
    /// `POST /api/drawings/{id}/views`.
    AddView,
    /// `DELETE /api/drawings/{id}/views/{view_id}`.
    RemoveView,
    /// `PATCH /api/drawings/{id}/views/{view_id}`.
    UpdateView,
    /// `DELETE /api/drawings/{id}`.
    DeleteDrawing,
    /// `POST /api/approvals/requests/{id}/decision`.
    DecideApproval,
    /// `POST /api/timeline/resketch`.
    Resketch,
    /// `POST /api/timeline/suppress`.
    SuppressFeature,
    /// `POST /api/drawings/{id}/added-dimensions` -- a dimension, a callout
    /// or a group added to a sheet, measured by the kernel.
    AddDimension,
    /// `PATCH /api/drawings/{id}/added-dimensions/{dim}` -- an added
    /// dimension pointed at other features, re-measured.
    ReattachDimension,
    /// `DELETE /api/drawings/{id}/added-dimensions/{dim}`.
    DeleteDimension,
    /// `POST /api/drawings/{id}/dimensions/{dim}/restore` -- a suppressed
    /// dimension brought back.
    RestoreDimension,
    /// `POST /api/drawings/{id}/restyle` -- locations as baseline, chain or
    /// ordinate.
    RestyleDimensions,
    /// `POST /api/drawings/{id}/count` -- equal features counted or
    /// uncounted.
    CountDimensions,
    /// `POST /api/drawings/{id}/notes` -- the sheet's written notes.
    SetNotes,
    /// `POST /api/part-graph/target/approve` -- a person approves a target.
    ApproveTarget,
    /// `POST /api/part-graph/target/waive` -- a person waives one node.
    WaiveTargetNode,
    /// A geometry call made for a node (`X-Roshera-Node`).
    BuildTaggedNode,
    /// `POST /api/part-graph/node/complete` -- a node's build ended.
    CompleteTargetNode,
    /// A geometry change made for no node (no `X-Roshera-Node`).
    BuildUntaggedGeometry,
    /// `POST /api/timeline/truncate`.
    TruncateHistory,
    /// `POST /api/timeline/clear`.
    ClearHistory,
    /// `PATCH /api/drawings/{id}/title-block` writing `approved_by`: a
    /// person approves the sheet (or withdraws its approval).
    ApproveSheet,
    /// An export that ships an artifact the kernel knows is defective: a
    /// solid verified unsound (`acknowledge_unsound`) or a sheet whose
    /// layout check fails (`acknowledge_layout_issues`). A release decision.
    ShipKnownDefect,
    /// `POST/PATCH/DELETE /api/agent/parts/{id}/datums`.
    DesignateDatum,
    /// `POST/PATCH/DELETE /api/agent/parts/{id}/fcf`.
    AuthorFcf,
    /// `POST/DELETE /api/agent/parts/{id}/size-tolerance`.
    SetTolerance,
    /// `POST /api/agent/parts/{id}/gdt/confirm`: a person confirms GD&T.
    ConfirmGdt,
}

impl DrawingAction {
    pub fn as_str(self) -> &'static str {
        match self {
            DrawingAction::SetDimension => "set_dimension",
            DrawingAction::AnnotateDimension => "annotate_dimension",
            DrawingAction::SetProjection => "set_projection",
            DrawingAction::SetSheet => "set_sheet",
            DrawingAction::SetScheme => "set_scheme",
            DrawingAction::Layout => "layout",
            DrawingAction::Rename => "rename",
            DrawingAction::SetTitleBlock => "set_title_block",
            DrawingAction::CreateApproval => "create_approval",
            DrawingAction::Mould => "mould",
            DrawingAction::MakeDrawing => "make_drawing",
            DrawingAction::AddView => "add_view",
            DrawingAction::RemoveView => "remove_view",
            DrawingAction::UpdateView => "update_view",
            DrawingAction::DeleteDrawing => "delete_drawing",
            DrawingAction::DecideApproval => "decide_approval",
            DrawingAction::Resketch => "resketch",
            DrawingAction::SuppressFeature => "suppress_feature",
            DrawingAction::AddDimension => "add_dimension",
            DrawingAction::ReattachDimension => "reattach_dimension",
            DrawingAction::DeleteDimension => "delete_dimension",
            DrawingAction::RestoreDimension => "restore_dimension",
            DrawingAction::RestyleDimensions => "restyle_dimensions",
            DrawingAction::CountDimensions => "count_dimensions",
            DrawingAction::SetNotes => "set_notes",
            DrawingAction::ApproveTarget => "approve_target",
            DrawingAction::WaiveTargetNode => "waive_target_node",
            DrawingAction::BuildTaggedNode => "build_tagged_node",
            DrawingAction::CompleteTargetNode => "complete_target_node",
            DrawingAction::BuildUntaggedGeometry => "build_untagged_geometry",
            DrawingAction::TruncateHistory => "truncate_history",
            DrawingAction::ClearHistory => "clear_history",
            DrawingAction::ApproveSheet => "approve_sheet",
            DrawingAction::ShipKnownDefect => "ship_known_defect",
            DrawingAction::DesignateDatum => "designate_datum",
            DrawingAction::AuthorFcf => "author_fcf",
            DrawingAction::SetTolerance => "set_tolerance",
            DrawingAction::ConfirmGdt => "confirm_gdt",
        }
    }

    /// The action a wire name names (an approval's recorded action).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            DrawingAction::SetDimension,
            DrawingAction::AnnotateDimension,
            DrawingAction::SetProjection,
            DrawingAction::SetSheet,
            DrawingAction::SetScheme,
            DrawingAction::Layout,
            DrawingAction::Rename,
            DrawingAction::SetTitleBlock,
            DrawingAction::CreateApproval,
            DrawingAction::Mould,
            DrawingAction::MakeDrawing,
            DrawingAction::AddView,
            DrawingAction::RemoveView,
            DrawingAction::UpdateView,
            DrawingAction::DeleteDrawing,
            DrawingAction::DecideApproval,
            DrawingAction::Resketch,
            DrawingAction::SuppressFeature,
            DrawingAction::AddDimension,
            DrawingAction::ReattachDimension,
            DrawingAction::DeleteDimension,
            DrawingAction::RestoreDimension,
            DrawingAction::RestyleDimensions,
            DrawingAction::CountDimensions,
            DrawingAction::SetNotes,
            DrawingAction::ApproveTarget,
            DrawingAction::WaiveTargetNode,
            DrawingAction::BuildTaggedNode,
            DrawingAction::CompleteTargetNode,
            DrawingAction::BuildUntaggedGeometry,
            DrawingAction::TruncateHistory,
            DrawingAction::ClearHistory,
            DrawingAction::ApproveSheet,
            DrawingAction::ShipKnownDefect,
            DrawingAction::DesignateDatum,
            DrawingAction::AuthorFcf,
            DrawingAction::SetTolerance,
            DrawingAction::ConfirmGdt,
        ]
        .into_iter()
        .find(|a| a.as_str() == name)
    }

    fn uid(self) -> Result<EntityUid, ApiError> {
        entity_uid("Action", self.as_str())
    }
}

/// What a change is made to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    Sheet(Uuid),
    /// A sheet's dimension: its id on the sheet, or its durable key.
    Dimension(Uuid, String),
    /// A recorded parameter: its branch, the event carrying it, its key.
    Parameter {
        branch: String,
        event: Uuid,
        parameter: String,
    },
    /// A feature of the history: its branch and its steps (sequences).
    Feature {
        branch: String,
        steps: String,
    },
    /// The target of one graph, as `<kind>/<key>` (`part/part:<uuid>`).
    Target(String),
    /// One branch's history, by its id.
    History(String),
    /// An exported artifact, as `<kind>/<id>` (`mesh/STL`, `drawing/<uuid>`).
    Artifact(String),
    /// One GD&T item of a part (`<part>/datum/<label>`).
    GdtItem(String),
}

impl Resource {
    /// The resource as a decision names it (`Sheet::<id>`, ...).
    pub fn label(&self) -> String {
        match self {
            Resource::Sheet(d) => format!("Sheet::{d}"),
            Resource::Dimension(d, dim) => format!("Dimension::{d}/{dim}"),
            Resource::Parameter {
                branch,
                event,
                parameter,
            } => format!("Parameter::{branch}/{event}/{parameter}"),
            Resource::Feature { branch, steps } => format!("Feature::{branch}/{steps}"),
            Resource::Target(graph) => format!("Target::{graph}"),
            Resource::History(branch) => format!("History::{branch}"),
            Resource::Artifact(a) => format!("Artifact::{a}"),
            Resource::GdtItem(g) => format!("GdtItem::{g}"),
        }
    }

    fn uid(&self) -> Result<EntityUid, ApiError> {
        match self {
            Resource::Sheet(d) => entity_uid("Sheet", &d.to_string()),
            Resource::Dimension(d, dim) => entity_uid("Dimension", &format!("{d}/{dim}")),
            Resource::Parameter {
                branch,
                event,
                parameter,
            } => entity_uid("Parameter", &format!("{branch}/{event}/{parameter}")),
            Resource::Feature { branch, steps } => {
                entity_uid("Feature", &format!("{branch}/{steps}"))
            }
            Resource::Target(graph) => entity_uid("Target", graph),
            Resource::History(branch) => entity_uid("History", branch),
            Resource::Artifact(a) => entity_uid("Artifact", a),
            Resource::GdtItem(g) => entity_uid("GdtItem", g),
        }
    }
}

fn entity_uid(ty: &str, id: &str) -> Result<EntityUid, ApiError> {
    let name = EntityTypeName::from_str(&format!("{NAMESPACE}::{ty}")).map_err(|e| {
        ApiError::new(
            ErrorCode::Internal,
            format!("the policy entity type {ty} is not a Cedar name: {e}"),
        )
    })?;
    Ok(EntityUid::from_type_name_and_id(name, EntityId::new(id)))
}

// ── Facts (the context, computed by the kernel) ────────────────────────

/// The facts of a change to a sheet (the schema's `SheetChange`), read from
/// the certificate and the layout check of the sheet before and of the
/// candidate after (see [`sheet::SheetReading`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SheetFacts {
    pub sound_before: bool,
    pub sound_after: bool,
    pub complete_before: bool,
    pub complete_after: bool,
    pub redundant_before: i64,
    pub redundant_after: i64,
    pub suppresses: bool,
    pub reason_given: bool,
    /// A person's stated reason for proceeding despite a drafting standard
    /// came with the request. Set by [`authorize_sheet`] only, on its second
    /// reading, never from a route's own claim.
    pub waiver_given: bool,
    /// The request comes from a verified login session
    /// ([`Principal::logged_in`]): a waiver is a person's signature, and a
    /// person's API key is a script. Set by [`authorize_sheet`] from the
    /// principal, never from a route's own claim.
    pub logged_in: bool,
}

/// The facts of a person's approval act (the schema's `ApprovalAct`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ApprovalActFacts {
    /// The credential is a verified login session ([`logged_in`]): not an
    /// API key, not the dev bypass credential. Approving a change, or an
    /// agent's request for one, is a person's signature (decision (a),
    /// Varun 2026-12-08).
    pub logged_in: bool,
    /// Four-eyes is on for this installation.
    pub four_eyes: bool,
    /// The decider is the user under whom the request was made.
    pub decider_is_requester: bool,
}

/// Whether a request comes from a person LOGGED IN: a verified login
/// session's credential -- not an API key, and not the dev bypass credential
/// a caller with no valid credential gets under `ROSHERA_DEV_INSECURE`. Every
/// person's signature needs it: the part graph's approvals and waivers (D7:
/// login is on for them even when the rest of the server runs without it),
/// a value change, a waiver, a sheet's approval, an approval of a change.
pub fn logged_in(auth: Option<&AuthInfo>) -> bool {
    auth.is_some_and(|a| !a.is_api_key && !crate::auth_middleware::is_dev_credential(a))
}

/// Whether four-eyes is on for this installation: `ROSHERA_FOUR_EYES` set
/// to `1` or `true` (read once at startup into `AppState::four_eyes`; logged
/// when on). Off by default.
pub fn four_eyes_from_env() -> bool {
    four_eyes_from(|k| std::env::var(k).ok())
}

/// Environment-getter seam of [`four_eyes_from_env`].
pub fn four_eyes_from<F: Fn(&str) -> Option<String>>(get: F) -> bool {
    let on = get("ROSHERA_FOUR_EYES")
        .map(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if on {
        tracing::info!(
            target: "policy",
            "ROSHERA_FOUR_EYES is on: the person deciding an approval request must not be              the user it was made under"
        );
    }
    on
}

/// Query of every sheet-changing route: `?waiver_reason=` -- a PERSON's
/// stated reason for proceeding despite a drafting standard (`std.*`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WaiverQuery {
    #[serde(default)]
    pub waiver_reason: Option<String>,
}

impl WaiverQuery {
    /// The reason, when one was given (blank is none).
    pub fn reason(&self) -> Option<&str> {
        self.waiver_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
    }
}

/// The facts of a value change (the schema's `ValueChange`): the kernel's
/// plan, or the history, moves the value, and whether a person's approval of
/// exactly this change came with the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ValueFacts {
    pub changes_value: bool,
    pub human_confirmed: bool,
    /// The request comes from a verified login session
    /// ([`Principal::logged_in`]).
    pub logged_in: bool,
    /// Four-eyes is on for this installation (`AppState::four_eyes`).
    pub four_eyes: bool,
    /// The approval presented was decided by the user making the change
    /// (read at use: the approval record's decider against this request's
    /// user). False when no approval was presented.
    pub approver_is_user: bool,
}

/// The facts of a feature's resketch or deletion (the schema's `PartEdit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PartEditFacts {
    /// The request comes from a verified login session.
    pub logged_in: bool,
}

/// The facts of a new sheet (the schema's `NewSheet`), read from its
/// certificate and its layout check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NewSheetFacts {
    pub sound_after: bool,
    pub complete_after: bool,
    pub redundant_after: i64,
}

impl NewSheetFacts {
    /// The facts of a sheet's reading.
    pub fn of(reading: &sheet::SheetReading) -> Self {
        NewSheetFacts {
            sound_after: reading.sound,
            complete_after: reading.complete,
            redundant_after: reading.redundant,
        }
    }
}

/// The facts of a sheet's approval (the schema's `SheetApproval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SheetApprovalFacts {
    /// The credential is a verified login session: an approval is a
    /// person's signature.
    pub logged_in: bool,
}

/// The facts of a part-graph act (the schema's `PartGraphAct`): measured by
/// the kernel (the target certificate), read from the event log (the target
/// and its hash) and the audit log (the approval), never from the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PartGraphFacts {
    /// A verified login session ([`logged_in`]).
    pub logged_in: bool,
    pub target_fully_defined: bool,
    pub hash_is_current: bool,
    pub target_approved_current: bool,
    pub node_in_target: bool,
    pub has_reason: bool,
}

/// The facts of a history rewrite (the schema's `HistoryRewrite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HistoryFacts {
    /// A `target.declare`, `target.amend` or `node.complete` would go.
    pub drops_target_events: bool,
    /// The history is the protected `main` trunk's.
    pub on_main: bool,
}

/// The facts of shipping a known defect (the schema's `KnownDefect`),
/// measured by the kernel: the solid's soundness reading and the sheet's
/// layout check -- and who asks. The escape a caller asked for is used only
/// when one is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct KnownDefectFacts {
    /// A solid the artifact carries was verified unsound.
    pub unsound: bool,
    /// The sheet's layout check has errors.
    pub layout_failed: bool,
    /// The request comes from a verified login session
    /// ([`Principal::logged_in`]): shipping a known defect is a person's
    /// signature. Set by `handlers::export::Shipper::decide` from the
    /// principal, never from a route's own claim.
    pub logged_in: bool,
}

/// The facts of a GD&T act (the schema's `GdtAct`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GdtFacts {
    /// The credential is a verified login session.
    pub logged_in: bool,
}

/// A rename or an approval: no facts beyond who and what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NoFacts {}

// ── Decisions ──────────────────────────────────────────────────────────

/// One authorization decision: who, what, on which facts, and which
/// policies decided it.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyDecision {
    pub principal: Principal,
    pub action: DrawingAction,
    pub resource: String,
    pub decision: &'static str,
    /// The `@id`s of the policies that decided it (for a permit, the
    /// permits that applied; for a refusal, the forbids that fired).
    pub policies: Vec<String>,
    /// The clause of every standards rule among `policies`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clauses: Vec<RuleCitation>,
    pub facts: Value,
    /// The approval the request presented, when it presented one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<Value>,
    /// The approval request a refusal opened (or found open) for a person to
    /// decide: `{id, state, ...}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_request: Option<Value>,
    /// A person's waiver of drafting standards that let this change through:
    /// `{policies, clauses, reason}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiver: Option<Value>,
    /// The digest of the rule bundle that decided it ([`bundle_digest`]).
    pub bundle_digest: String,
}

impl PolicyDecision {
    pub fn allowed(&self) -> bool {
        self.decision == "allow"
    }

    /// `Ok(self)` for a permit; for a refusal, the typed error naming the
    /// policies that refused it. Logged either way.
    pub fn into_result(self) -> Result<Self, ApiError> {
        tracing::info!(
            target: "policy",
            principal = ?self.principal.kind,
            user = %self.principal.user_id,
            action = self.action.as_str(),
            resource = %self.resource,
            decision = self.decision,
            policies = ?self.policies,
            "drawing policy decision"
        );
        if self.allowed() {
            return Ok(self);
        }
        let who = match self.principal.kind {
            PrincipalType::Human => "a person",
            PrincipalType::Agent => "an agent",
        };
        let cited = self
            .policies
            .iter()
            .map(|id| {
                match self
                    .clauses
                    .iter()
                    .find(|c| &c.id == id)
                    .and_then(|c| c.clause.as_deref())
                {
                    Some(clause) => format!("{id} ({clause})"),
                    None => id.clone(),
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut message = format!(
            "{} by {who} on {} is refused by policy {cited}; nothing was changed",
            self.action.as_str(),
            self.resource
        );
        if let Some(note) = self.principal.rejected_credential_note() {
            message.push_str(&note);
        }
        let waiting = self
            .approval_request
            .as_ref()
            .and_then(|r| r["id"].as_str())
            .filter(|_| {
                self.policies
                    .iter()
                    .any(|p| p == "authority.agent_value_needs_human")
            });
        let hint = match waiting {
            Some(id) => Some(approval_request_hint(id)),
            None => hint_for(&self.policies, self.action),
        };
        let mut error = ApiError::new(ErrorCode::PolicyDenied, message).with_details(json!({
            "gate": "drawing_policy",
            "decision": self,
            "approval_request": self.approval_request,
        }));
        if let Some(h) = hint {
            error = error.with_hint(h);
        }
        Err(error)
    }

    /// The decision as recorded on the timeline event of the change.
    pub fn facet(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({ "decision": self.decision }))
    }

    /// Attach the decision to the event the route records for the change.
    /// A facet that cannot be written is logged and the event recorded
    /// without it (the change itself was authorized).
    pub fn stamp(&self, mut op: RecordedOperation) -> RecordedOperation {
        if let Err(e) = op.facets.set_facet(POLICY_FACET, &self.facet()) {
            tracing::warn!(target: "policy", error = %e, "decision facet not written");
        }
        op
    }
}

/// What an agent is told when its value change waits on a person: the
/// request id, where the person approves it, and how to retry.
pub fn approval_request_hint(id: &str) -> String {
    format!(
        "A person must approve this change. Approval request {id} is waiting for them: \
         ask the person to approve it in the Roshera app, then retry this exact change \
         with approval_request_id \"{id}\". It confirms this one change, once."
    )
}

/// What the caller can do about a refusal, per rule -- and, for the
/// dimension tools, per action: the tool to use instead.
pub(crate) fn hint_for(policies: &[String], action: DrawingAction) -> Option<String> {
    let first = policies.first()?;
    let dimension_hint = match (first.as_str(), action) {
        ("std.iso129_1.dimension_once", DrawingAction::AddDimension) => Some(
            "The sheet states this dimension already (ISO 129-1: each once). Move the one it \
             has (drawing_move_dimension) or restyle it (drawing_restyle_dimensions); to state \
             it here instead, remove the other first (drawing_remove_dimension, or \
             drawing_delete_added_dimension for one you added).",
        ),
        ("std.iso129_1.dimension_once", DrawingAction::RestoreDimension) => Some(
            "Restoring it would state a dimension twice: it was taken off because the sheet \
             states it elsewhere. Remove that statement first (drawing_remove_dimension or \
             drawing_delete_added_dimension), then restore this one.",
        ),
        ("std.iso129_1.dimension_once", DrawingAction::ReattachDimension) => Some(
            "Those features are dimensioned on the sheet already: reattach it to others, or \
             delete it (drawing_delete_added_dimension).",
        ),
        ("std.iso129_1.dimension_once", DrawingAction::RestyleDimensions) => Some(
            "In that style a location would be stated a second time (the sheet states it \
             elsewhere already): remove the other statement first (drawing_remove_dimension, \
             or drawing_delete_added_dimension for one you added), or keep this style.",
        ),
        ("std.iso129_1.dimension_once", DrawingAction::CountDimensions) => Some(
            "Stated one by one, a feature would be stated a second time: keep the count, or \
             remove the other statement first (drawing_remove_dimension).",
        ),
        ("authority.no_unsound_commit", DrawingAction::AnnotateDimension) => Some(
            "The change would print something untrue of the part (a precision that rounds \
             the value by more than the sheet's 0.1 mm oracle prints a size the part does not \
             have): give more decimal places in drawing_dimension_properties, or leave it.",
        ),
        (
            "authority.no_unsound_commit",
            DrawingAction::AddDimension
            | DrawingAction::ReattachDimension
            | DrawingAction::RestyleDimensions
            | DrawingAction::CountDimensions
            | DrawingAction::DeleteDimension
            | DrawingAction::RestoreDimension,
        ) => Some(
            "The change would make the sheet state something untrue of the part; read \
             drawing_certificate for the fact it breaks and choose another change.",
        ),
        // No rule permits it (Cedar's default deny): the shipped bundle
        // leaves these to an installation's own permit, never to a flag.
        ("default_deny", DrawingAction::ShipKnownDefect) => Some(
            "The kernel knows this artifact is defective (a solid verified unsound, or a sheet \
             whose layout check fails); shipping it anyway is a release decision, a person's. \
             Fix the defect (verify_part names it), or ask the person to export it. An \
             installation may permit agents to export such DRAFTS with its own rule beside \
             policies/release.cedar.",
        ),
        ("default_deny", DrawingAction::TruncateHistory | DrawingAction::ClearHistory) => Some(
            "Rewriting history is a person's act. An installation may permit agents to rewrite \
             a branch other than main (an Explore mode) with its own rule beside \
             policies/part_graph.cedar; main is never an agent's to rewrite.",
        ),
        _ => None,
    };
    if let Some(h) = dimension_hint {
        return Some(h.to_string());
    }
    let hint = match first.as_str() {
        "authority.agent_value_needs_human" => {
            "A person confirms this change first: the refusal opens an approval request \
             (GET /api/approvals/requests?state=pending) the person approves in the app; \
             then retry with its approval_request_id."
        }
        "authority.agent_part_edit_needs_human" => {
            "Resketching or deleting a feature changes the part: ask the person to make \
             that change in the app."
        }
        "authority.person_value_needs_login" | "authority.person_part_edit_needs_login" => {
            "A person changes the part at the app, signed in: an API key -- even one made for \
             a person -- is a script, and so is a server running without login. Sign in and \
             make the change there."
        }
        "authority.agent_suppression_needs_reason" => {
            "Give the reason the dimension is taken off the sheet."
        }
        "authority.sheet_approval_is_human" => {
            "Approving a sheet is a person's act: leave approved_by to the person, in the app."
        }
        "authority.sheet_approval_needs_login" => {
            "A sheet is approved by a person signed in at the app; the approver written is \
             their login. An API key -- even one made for a person -- cannot approve."
        }
        "authority.approval_is_human" => {
            "Only a person approves or declines a change: ask the engineer to decide it in \
             the app."
        }
        "release.known_defect_needs_login" => {
            "Shipping what the kernel knows is defective is a person's signature, made signed \
             in at the app: an API key -- even one made for a person -- cannot give it, and \
             neither can a server running without login. Fix the defect (verify_part names \
             it), or sign in and export the draft there."
        }
        "authority.approval_needs_interactive_session" => {
            "Approving or declining a change is a person's signature, made signed in at the \
             app: an API key -- even one made for a person -- cannot give it, and neither can \
             a server running without login. Sign in and decide it there."
        }
        "authority.no_unsound_commit" => {
            "The change would make the sheet state something untrue of the part; \
             choose another change."
        }
        id if id.starts_with("std.") => {
            "The change breaks the cited drafting standard. A person signed in at the app may \
             proceed anyway with a stated reason (?waiver_reason=...); an agent may not, nor an \
             API key."
        }
        _ => return None,
    };
    Some(hint.to_string())
}

impl PolicyEngine {
    /// The digest of the rule bundle this engine was built from.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Decide whether `principal` may make this change on these facts.
    ///
    /// `facts` must be the kernel's facts of the candidate. A request the
    /// schema rejects, or an evaluation error in any policy, refuses (an
    /// erroring `forbid` is skipped by Cedar, so honouring the answer would
    /// open what the policy closes).
    pub fn authorize<F: Serialize>(
        &self,
        principal: &Principal,
        action: DrawingAction,
        resource: &Resource,
        facts: &F,
    ) -> Result<PolicyDecision, ApiError> {
        let facts_json = serde_json::to_value(facts).map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!("policy facts do not serialize: {e}"),
            )
        })?;
        let action_uid = action.uid()?;
        let context =
            Context::from_json_value(facts_json.clone(), Some((&self.schema, &action_uid)))
                .map_err(|e| {
                    ApiError::new(
                        ErrorCode::Internal,
                        format!(
                            "the facts of {} do not match the policy schema: {e}",
                            action.as_str()
                        ),
                    )
                })?;
        let request = Request::new(
            principal.uid()?,
            action_uid,
            resource.uid()?,
            context,
            Some(&self.schema),
        )
        .map_err(|e| {
            ApiError::new(
                ErrorCode::Internal,
                format!(
                    "the request for {} does not match the policy schema: {e}",
                    action.as_str()
                ),
            )
        })?;
        let response =
            Authorizer::new().is_authorized(&request, &self.policies, &Entities::empty());
        let errors: Vec<String> = response
            .diagnostics()
            .errors()
            .map(|e| e.to_string())
            .collect();
        let mut policies: Vec<String> = response
            .diagnostics()
            .reason()
            .map(|id| id.to_string())
            .collect();
        policies.sort();
        let allowed = response.decision() == Decision::Allow && errors.is_empty();
        if !errors.is_empty() {
            policies.push("policy_evaluation_error".to_string());
        } else if !allowed && policies.is_empty() {
            // No permit applied and no forbid fired: Cedar's default deny.
            policies.push("default_deny".to_string());
        }
        let clauses = policies
            .iter()
            .filter_map(|id| self.rules.get(id))
            .filter(|r| r.clause.is_some())
            .cloned()
            .collect();
        let mut facts_out = facts_json;
        if !errors.is_empty() {
            facts_out = json!({ "facts": facts_out, "evaluation_errors": errors });
        }
        Ok(PolicyDecision {
            principal: principal.clone(),
            action,
            resource: resource.label(),
            decision: if allowed { "allow" } else { "deny" },
            policies,
            clauses,
            facts: facts_out,
            approval: None,
            approval_request: None,
            waiver: None,
            bundle_digest: self.digest.clone(),
        })
    }
}

/// Decide a sheet change, honouring a PERSON's waiver of drafting
/// standards: when the change is refused by `std.*` rules alone, the
/// principal is a Human and `waiver_reason` is given, it is decided again
/// with `waiver_given` and, when that permits it, the waiver is recorded on
/// the timeline (`policy.waived`, with the reason and the waived policy ids)
/// and carried on the decision. An agent's waiver, and any refusal by an
/// authority rule (`authority.no_unsound_commit` included), stand.
pub fn authorize_sheet(
    state: &crate::AppState,
    principal: &Principal,
    action: DrawingAction,
    resource: &Resource,
    mut facts: SheetFacts,
    waiver_reason: Option<&str>,
) -> Result<PolicyDecision, ApiError> {
    let engine = engine()?;
    facts.waiver_given = false;
    facts.logged_in = principal.logged_in;
    let first = engine.authorize(principal, action, resource, &facts)?;
    if first.allowed() {
        return first.into_result();
    }
    let reason = waiver_reason.map(str::trim).filter(|r| !r.is_empty());
    let only_standards =
        !first.policies.is_empty() && first.policies.iter().all(|p| p.starts_with("std."));
    if let (PrincipalType::Human, true, Some(reason)) = (principal.kind, only_standards, reason) {
        facts.waiver_given = true;
        let mut waived = engine.authorize(principal, action, resource, &facts)?;
        if waived.allowed() {
            waived.waiver = Some(json!({
                "policies": first.policies,
                "clauses": first.clauses,
                "reason": reason,
            }));
            // A waiver the audit log cannot hold is no waiver: the change
            // is refused, nothing changed (audit S5).
            approvals::record_waiver(state, &waived)?;
            return waived.into_result();
        }
    }
    approvals::record_denial(state, &first);
    first.into_result()
}

/// What [`authorize_sheet`] would decide with no waiver, recording nothing:
/// for a preview, which changes nothing.
pub fn judge_sheet(
    principal: &Principal,
    action: DrawingAction,
    resource: &Resource,
    mut facts: SheetFacts,
) -> Result<PolicyDecision, ApiError> {
    facts.waiver_given = false;
    facts.logged_in = principal.logged_in;
    engine()?
        .authorize(principal, action, resource, &facts)?
        .into_result()
}

/// Decide, then refuse typed on a deny: the call every route makes. A
/// refusal is recorded on the document's timeline as a `policy.denied`
/// event naming the principal and the policy ids
/// ([`approvals::record_denial`]) before the typed error is returned.
pub fn authorize<F: Serialize>(
    state: &crate::AppState,
    principal: &Principal,
    action: DrawingAction,
    resource: &Resource,
    facts: &F,
) -> Result<PolicyDecision, ApiError> {
    let decision = engine()?.authorize(principal, action, resource, facts)?;
    if !decision.allowed() {
        approvals::record_denial(state, &decision);
    }
    decision.into_result()
}

#[cfg(test)]
mod tests;
