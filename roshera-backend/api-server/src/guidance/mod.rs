//! Agent guidance, phase 1 (vault plan `2026-12-03-agent-guidance-phase1.md`,
//! Tasks 5 and 6): the reasoning trail recorded as evidence, the facts the
//! rulebook reads, and the rule readings every sheet edit answers with.
//!
//! **Evidence** -- the looks (`render_part`, `scene_orbit`), the sections
//! (`part_section`) and the stated decisions (`POST /api/guidance/decisions`)
//! -- is appended to the document's audit log (`guidance.look`,
//! `guidance.section`, `guidance.decision`) and indexed here by the PART KEY
//! ([`part_key`]): the model's scope (its document, or its part document)
//! and the solid's PERSISTENT id. A solid's persistent id is seeded from the
//! event that created it and kept by a boolean (the base's), so it is the
//! same after a restart, a document reopen, an undo or a timeline replay --
//! where the public object UUID is minted afresh and the part id may change.
//! A solid with no persistent id is keyed by its id in its model: such
//! evidence does not survive a replay, and says so in its key (`solid:`).
//!
//! A look stores only the faces it newly showed (the seen set is a union, so
//! replaying the deltas is exact); the index keeps the last [`MAX_LOOKS`]
//! looks beside the union. The index is rebuilt from the audit log when a
//! document opens ([`GuidanceState::rebuild`], from `durability::boot_replay`).
//! An agent's look counts as seen; a person's is kept in `looks` only (spec
//! 12a: a person's viewing satisfies only rules addressed to people).
//!
//! **Part facts** are computed once per part and kept in a small LRU cache
//! ([`FACTS_CAP`]) on the part key, its face keys and the decided process;
//! a sheet edit reads them from the cache only, never computing them
//! ([`facts_for_sheet`]). Datums are read from the model afresh every time:
//! designating one changes no face, so no cache key. Every render a look
//! records and every part-facts computation runs on a blocking thread, the
//! model read there, never on the async workers.

#[cfg(test)]
mod route_tests;
pub(crate) mod routes;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::sync::RwLock;

use geometry_engine::drawing::{Drawing, SheetReadbackCertificate, ViewSource};
use geometry_engine::guidance::{
    check, evaluate, face_key, faces_cut_by_plane, faces_visible_from, part_datums,
    part_facts_with_process, sheet_inputs_with, topology_digest, Actor, Decision, DecisionTopic,
    Evidence, Facts, IssueRef, Look, PartFacts, Rulebook, SheetInputs, Verdict, LOOK_PX,
};
use geometry_engine::primitives::topology_builder::BRepModel;
use geometry_engine::tessellation::TessellationParams;

use crate::audit_log::{AuditEntry, AuditLog};
use crate::error_catalog::{ApiError, ErrorCode};
use crate::part_mgr::ModelKey;
use crate::AppState;

/// The audit entry kinds the evidence index is built from.
pub(crate) const LOOK_KIND: &str = "guidance.look";
pub(crate) const SECTION_KIND: &str = "guidance.section";
pub(crate) const DECISION_KIND: &str = "guidance.decision";
/// The audit entry kind a change of verdicts is recorded under (spec 12a).
pub(crate) const VERDICTS_KIND: &str = "guidance.verdicts";

/// The packs a sheet edit re-reads: everything but the reading pack, whose
/// verdicts a sheet edit cannot change.
pub(crate) const SHEET_PACKS: &[&str] = &["drafting", "existing"];
/// The pack of the part's reading.
pub(crate) const READING_PACK: &str = "reading";
/// The rule whose check counts what is still unseen.
const LOOK_RULE: &str = "read.look_every_side";

/// The looks the index keeps per part (the seen set keeps every face).
pub(crate) const MAX_LOOKS: usize = 32;
/// The part facts the cache keeps (least recently used out).
pub(crate) const FACTS_CAP: usize = 16;

/// The process tags a Process decision may name: the DFM packs.
pub(crate) const PROCESS_TAGS: &[&str] = &[
    "cnc_3_axis",
    "cnc_turning",
    "sheet_metal",
    "casting",
    "fdm",
    "injection_molding",
];

/// The scope of a model: its document (`doc:<id>`) or its part document
/// (`part:<uuid>`). Two models never share a scope, so their solids never
/// share a part key.
pub(crate) fn scope_of(key: &ModelKey) -> String {
    match key {
        ModelKey::Part { id } => format!("part:{id}"),
        ModelKey::Legacy { document_id } => format!("doc:{document_id}"),
    }
}

/// The part key of `solid` in `model` (of scope `scope`): `<scope>/pid:<hex>`
/// by the solid's persistent id, or `<scope>/solid:<id>` for a solid without
/// one (not stable across a replay). See the module documentation.
pub(crate) fn part_key(scope: &str, model: &BRepModel, solid: u32) -> String {
    match model.solid_pid(solid) {
        Some(pid) => format!("{scope}/pid:{:032x}", pid.0),
        None => format!("{scope}/solid:{solid}"),
    }
}

/// [`part_key`] of `solid` in the model `handle` (scope of `model_key`).
pub(crate) async fn part_key_of(
    model_key: &ModelKey,
    handle: &Arc<RwLock<BRepModel>>,
    solid: u32,
) -> String {
    let model = handle.read().await;
    part_key(&scope_of(model_key), &model, solid)
}

/// The part key of `solid` in the legacy model, scoped to the active
/// document: what the routes key it by without `X-Roshera-Part-Id`.
#[cfg(test)]
pub(crate) async fn legacy_part_key(state: &AppState, solid: u32) -> String {
    let document_id = state.active_document.read().await.clone();
    part_key_of(&ModelKey::Legacy { document_id }, &state.model, solid).await
}

/// The cached facts of `solid` of the legacy model, under its decided
/// process (test hook).
#[cfg(test)]
pub(crate) async fn cached_legacy_facts(state: &AppState, solid: u32) -> Option<Arc<PartFacts>> {
    let part = legacy_part_key(state, solid).await;
    let process = process_of(&state.guidance.evidence(&part));
    let model = state.model.read().await;
    let digest = topology_digest(&model, solid)?;
    state.guidance.cached(&part, &digest, process.as_deref())
}

/// What recording a look or a section did, for its answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Recorded {
    pub recorded: bool,
    pub reason: Option<String>,
    /// Faces this record added to the agent's seen (or cut) set.
    pub newly: usize,
    /// Outside-visible faces still unseen -- counted by the reading rule's
    /// own check -- when the part's facts are cached.
    pub still_unseen: Option<usize>,
}

impl Recorded {
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Recorded {
            recorded: false,
            reason: Some(reason.into()),
            newly: 0,
            still_unseen: None,
        }
    }

    /// The `guidance` block of a look's answer.
    pub(crate) fn look_json(&self) -> Value {
        let mut v = json!({
            "recorded": self.recorded,
            "newly_seen": self.newly,
            "still_unseen": self.still_unseen,
        });
        if let (Some(obj), Some(r)) = (v.as_object_mut(), &self.reason) {
            obj.insert("reason".to_string(), json!(r));
        }
        if self.still_unseen.is_none() && self.recorded {
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "note".to_string(),
                    json!("the part has not been read yet: guidance_status reads it"),
                );
            }
        }
        v
    }

    /// The `guidance` block of a section's answer.
    pub(crate) fn section_json(&self) -> Value {
        let mut v = json!({ "recorded": self.recorded, "newly_cut": self.newly });
        if let (Some(obj), Some(r)) = (v.as_object_mut(), &self.reason) {
            obj.insert("reason".to_string(), json!(r));
        }
        v
    }
}

/// `(part key, topology digest, process)`.
type FactsKey = (String, String, Option<String>);

/// The evidence index, the part-facts cache and the latest reading of each
/// part. See the module documentation.
pub struct GuidanceState {
    evidence: DashMap<String, Evidence>,
    facts: DashMap<FactsKey, Arc<PartFacts>>,
    /// Use order of `facts`, least recent first: what the cap evicts.
    facts_order: std::sync::Mutex<VecDeque<FactsKey>>,
    /// The latest reading-pack verdicts of each part: what a sheet edit
    /// copies unchanged.
    reading: DashMap<String, Vec<Verdict>>,
    /// A rulebook other than the built-in one (tests only).
    rulebook: Option<Result<Rulebook, String>>,
    /// Test hook: face-id renders made to record looks, and the size of the
    /// last one.
    pub(crate) look_renders: AtomicUsize,
    pub(crate) last_look_px: AtomicUsize,
    /// Test hook: part facts computed (cache misses).
    pub(crate) facts_computed: AtomicUsize,
}

impl GuidanceState {
    pub(crate) fn new() -> Self {
        GuidanceState {
            evidence: DashMap::new(),
            facts: DashMap::new(),
            facts_order: std::sync::Mutex::new(VecDeque::new()),
            reading: DashMap::new(),
            rulebook: None,
            look_renders: AtomicUsize::new(0),
            last_look_px: AtomicUsize::new(0),
            facts_computed: AtomicUsize::new(0),
        }
    }

    /// A state reading the rulebook built from `packs` instead of the
    /// built-in one: a fixture rulebook (an `ask` rule; a broken pack).
    #[cfg(test)]
    pub(crate) fn with_rulebook(packs: &[(&str, &str)]) -> Self {
        let mut s = Self::new();
        s.rulebook = Some(
            geometry_engine::guidance::parse_rulebook(packs).map_err(|e| format!("rulebook: {e}")),
        );
        s
    }

    /// The rulebook in force, or why there is none.
    pub(crate) fn book(&self) -> Result<&Rulebook, String> {
        match &self.rulebook {
            Some(r) => r.as_ref().map_err(Clone::clone),
            None => geometry_engine::guidance::builtin().map_err(|e| format!("rulebook: {e}")),
        }
    }

    fn apply(&self, kind: &str, params: &Value, at: &str) {
        let Some(part) = params.get("part").and_then(Value::as_str) else {
            return;
        };
        let by: Option<Actor> = params
            .get("by")
            .cloned()
            .and_then(|b| serde_json::from_value(b).ok());
        let pids = params
            .get("pids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|p| p.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let v3 = |name: &str| -> Option<[f64; 3]> {
            let a = params.get(name)?.as_array()?;
            Some([
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
            ])
        };
        let mut e = self.evidence.entry(part.to_string()).or_default();
        match kind {
            LOOK_KIND => {
                let (Some(by), Some(dir)) = (by, v3("dir")) else {
                    return;
                };
                if by.is_agent() {
                    e.seen.extend(pids);
                }
                e.looks.push(Look {
                    dir,
                    by,
                    at: at.to_string(),
                });
                let over = e.looks.len().saturating_sub(MAX_LOOKS);
                e.looks.drain(..over);
            }
            SECTION_KIND => {
                if by.is_some_and(|b| b.is_agent()) {
                    e.cut.extend(pids);
                }
            }
            DECISION_KIND => {
                if let Some(d) = params
                    .get("decision")
                    .cloned()
                    .and_then(|d| serde_json::from_value::<Decision>(d).ok())
                {
                    e.decisions.push(d);
                }
            }
            _ => {}
        }
    }

    /// Append `kind` to the audit log, then index it. Nothing is indexed
    /// when the append fails: the index never holds what the log does not.
    fn record(&self, audit: &AuditLog, kind: &str, params: Value) -> Result<AuditEntry, String> {
        let entry = audit.append(kind, params)?;
        self.apply(kind, &entry.params, &entry.at.to_rfc3339());
        Ok(entry)
    }

    /// The faces of `pids` the part's agent-seen (or cut) set does not hold
    /// yet: what a record stores. A person's records store none (they add
    /// nothing to either set).
    fn newly(&self, part: &str, pids: &[String], by: &Actor, cut: bool) -> Vec<String> {
        if !by.is_agent() {
            return Vec::new();
        }
        match self.evidence.get(part) {
            Some(e) => {
                let held = if cut { &e.cut } else { &e.seen };
                pids.iter()
                    .filter(|p| !held.contains(*p))
                    .cloned()
                    .collect()
            }
            None => pids.to_vec(),
        }
    }

    /// Record a look along `dir` (camera to scene) that newly showed
    /// `newly_seen`.
    pub(crate) fn record_look(
        &self,
        audit: &AuditLog,
        part: &str,
        dir: [f64; 3],
        newly_seen: Vec<String>,
        by: Actor,
        session: Option<String>,
    ) -> Result<(), String> {
        self.record(
            audit,
            LOOK_KIND,
            json!({ "part": part, "dir": dir, "pids": newly_seen, "by": by, "session": session }),
        )
        .map(|_| ())
    }

    /// Record a section through `origin` square to `normal` that newly cut
    /// `newly_cut`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_section(
        &self,
        audit: &AuditLog,
        part: &str,
        origin: [f64; 3],
        normal: [f64; 3],
        newly_cut: Vec<String>,
        by: Actor,
        session: Option<String>,
    ) -> Result<(), String> {
        self.record(
            audit,
            SECTION_KIND,
            json!({ "part": part, "origin": origin, "normal": normal,
                    "pids": newly_cut, "by": by, "session": session }),
        )
        .map(|_| ())
    }

    /// Record a stated decision.
    pub(crate) fn record_decision(
        &self,
        audit: &AuditLog,
        part: &str,
        d: Decision,
    ) -> Result<(), String> {
        self.record(audit, DECISION_KIND, json!({ "part": part, "decision": d }))
            .map(|_| ())
    }

    /// Rebuild the evidence index from the audit log's entries: what a
    /// document open does. Replaces the index (a document switch re-enters
    /// it with another document's log) and drops the readings and facts of
    /// the document before.
    pub(crate) fn rebuild(&self, entries: &[AuditEntry]) {
        self.evidence.clear();
        self.reading.clear();
        self.facts.clear();
        if let Ok(mut order) = self.facts_order.lock() {
            order.clear();
        }
        for e in entries {
            if matches!(e.kind.as_str(), LOOK_KIND | SECTION_KIND | DECISION_KIND) {
                self.apply(&e.kind, &e.params, &e.at.to_rfc3339());
            }
        }
    }

    /// What was recorded of the reading of the part `part`.
    pub(crate) fn evidence(&self, part: &str) -> Evidence {
        self.evidence
            .get(part)
            .map(|e| e.clone())
            .unwrap_or_default()
    }

    /// Note `key` as just used, evicting the least recently used past the
    /// cap.
    fn touch(&self, key: &FactsKey) {
        let evicted: Vec<FactsKey> = match self.facts_order.lock() {
            Ok(mut order) => {
                order.retain(|k| k != key);
                order.push_back(key.clone());
                let over = order.len().saturating_sub(FACTS_CAP);
                order.drain(..over).collect()
            }
            Err(_) => Vec::new(),
        };
        for k in evicted {
            self.facts.remove(&k);
        }
    }

    /// The part's facts for `process`: cached on the part key, its face keys
    /// and the process; computed on a miss. Blocking work: call it on a
    /// blocking thread.
    pub(crate) fn part_facts(
        &self,
        model: &BRepModel,
        solid: u32,
        part: &str,
        process: Option<&str>,
    ) -> Option<Arc<PartFacts>> {
        let digest = topology_digest(model, solid)?;
        let key = (part.to_string(), digest, process.map(str::to_string));
        if let Some(f) = self.facts.get(&key).map(|f| Arc::clone(&f)) {
            self.touch(&key);
            return Some(f);
        }
        let facts = Arc::new(part_facts_with_process(model, solid, process)?);
        self.facts_computed.fetch_add(1, Ordering::SeqCst);
        self.remember(key, Arc::clone(&facts));
        Some(facts)
    }

    /// Cache `facts` under `key`, evicting the least recently used past
    /// [`FACTS_CAP`].
    fn remember(&self, key: FactsKey, facts: Arc<PartFacts>) {
        self.facts.insert(key.clone(), facts);
        self.touch(&key);
    }

    /// The part's facts from the cache only, for its faces `digest` and
    /// `process`.
    fn cached(&self, part: &str, digest: &str, process: Option<&str>) -> Option<Arc<PartFacts>> {
        self.facts
            .get(&(
                part.to_string(),
                digest.to_string(),
                process.map(str::to_string),
            ))
            .map(|f| Arc::clone(&f))
    }

    /// How many entries the part-facts cache holds (test hook).
    #[cfg(test)]
    pub(crate) fn facts_len(&self) -> usize {
        self.facts.len()
    }

    /// The latest reading-pack verdicts of the part.
    pub(crate) fn reading_of(&self, part: &str) -> Option<Vec<Verdict>> {
        self.reading.get(part).map(|v| v.clone())
    }

    fn set_reading(&self, part: &str, verdicts: Vec<Verdict>) {
        self.reading.insert(part.to_string(), verdicts);
    }

    /// The faces a look along `dir` shows, as evidence keys: ONE face-id
    /// render at [`LOOK_PX`]. Blocking work.
    fn look_pids(&self, model: &BRepModel, solid: u32, dir: [f64; 3]) -> Option<Vec<String>> {
        self.look_renders.fetch_add(1, Ordering::SeqCst);
        self.last_look_px.store(LOOK_PX as usize, Ordering::SeqCst);
        let shown = faces_visible_from(
            model,
            solid,
            &[dir],
            LOOK_PX,
            &TessellationParams::default(),
        )?;
        Some(shown.keys().map(|f| face_key(model, *f)).collect())
    }
}

/// What a blocking thread read of one part for a look or a status.
struct PartRead {
    solid: u32,
    part: String,
    /// The faces the look showed (looks only).
    pids: Option<Vec<String>>,
    digest: Option<String>,
    datums: Vec<(String, Option<String>)>,
}

/// Read each of `solids` of the model `handle` on a blocking thread: the
/// faces a look along `dir` shows (when `dir` is given), the part key, the
/// face digest and the datums.
async fn read_parts(
    state: &AppState,
    handle: &Arc<RwLock<BRepModel>>,
    scope: String,
    solids: Vec<u32>,
    dir: Option<[f64; 3]>,
) -> Result<Vec<PartRead>, String> {
    let guidance = Arc::clone(&state.guidance);
    let handle = Arc::clone(handle);
    tokio::task::spawn_blocking(move || {
        let model = handle.blocking_read();
        solids
            .into_iter()
            .map(|solid| PartRead {
                solid,
                part: part_key(&scope, &model, solid),
                pids: dir.and_then(|d| guidance.look_pids(&model, solid, d)),
                digest: topology_digest(&model, solid),
                datums: part_datums(&model, solid),
            })
            .collect()
    })
    .await
    .map_err(|e| format!("the look's reading task failed: {e}"))
}

/// The reading facts of a part from its cached facts (with its datums as
/// read now) and its evidence as it stands.
fn reading_facts(state: &AppState, read: &PartRead, has_sheet: bool) -> Option<Facts> {
    let evidence = state.guidance.evidence(&read.part);
    let process = process_of(&evidence);
    let cached = state
        .guidance
        .cached(&read.part, read.digest.as_deref()?, process.as_deref())?;
    let mut part = (*cached).clone();
    part.datums = read.datums.clone();
    Some(Facts {
        part: Some(part),
        sheet: SheetInputs {
            has_sheet,
            ..SheetInputs::default()
        },
        plan_confirmed: plan_confirmed(&evidence),
        evidence,
        lifecycle: None,
        profile: None,
    })
}

/// Record a look along `dir` at each of `solids` (the model `handle`, scope
/// of `model_key`): the faces it showed computed on a blocking thread, each
/// part's newly seen faces appended to the audit log, and -- for a part
/// whose facts are cached -- what is still unseen counted by the reading
/// rule's own check and the part's reading verdicts refreshed, so the next
/// sheet edit's `next` does not propose a look already made. Never fails
/// the look: a failure is the answer's `reason`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_looks(
    state: &AppState,
    handle: &Arc<RwLock<BRepModel>>,
    model_key: &ModelKey,
    solids: Vec<u32>,
    dir: [f64; 3],
    by: Actor,
    session: Option<String>,
) -> Vec<(u32, Recorded)> {
    let reads = match read_parts(
        state,
        handle,
        scope_of(model_key),
        solids.clone(),
        Some(dir),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return solids
                .into_iter()
                .map(|s| (s, Recorded::failed(e.clone())))
                .collect()
        }
    };
    let drawn = state.drawings.solids_drawn().await;
    let mut out = Vec::with_capacity(reads.len());
    for read in reads {
        let Some(pids) = &read.pids else {
            out.push((
                read.solid,
                Recorded::failed("the part tessellates to nothing, so no face was seen"),
            ));
            continue;
        };
        let newly = state.guidance.newly(&read.part, pids, &by, false);
        let n = newly.len();
        if let Err(e) = state.guidance.record_look(
            &state.audit_log,
            &read.part,
            dir,
            newly,
            by.clone(),
            session.clone(),
        ) {
            out.push((read.solid, Recorded::failed(e)));
            continue;
        }
        let has_sheet = drawn.contains(&(scope_of(model_key), read.solid));
        let still_unseen = reading_facts(state, &read, has_sheet).map(|facts| {
            let params = state
                .guidance
                .book()
                .ok()
                .and_then(|b| b.rules.iter().find(|r| r.id == LOOK_RULE))
                .map(|r| r.params.clone())
                .unwrap_or_else(|| json!({}));
            let unseen = check("unseen_faces")
                .map(|c| c(&facts, &params))
                .unwrap_or_default()
                .first()
                .and_then(|f| f.values.get("n").and_then(|n| n.parse().ok()))
                .unwrap_or(0);
            if let Ok(book) = state.guidance.book() {
                state
                    .guidance
                    .set_reading(&read.part, evaluate(book, &facts, Some(&[READING_PACK])));
            }
            unseen
        });
        out.push((
            read.solid,
            Recorded {
                recorded: true,
                reason: None,
                newly: n,
                still_unseen,
            },
        ));
    }
    out
}

/// Record a section of `solid` through `origin` square to `normal`: the
/// faces it cuts computed on a blocking thread, the newly cut appended.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_section_of(
    state: &AppState,
    handle: &Arc<RwLock<BRepModel>>,
    model_key: &ModelKey,
    solid: u32,
    origin: [f64; 3],
    normal: [f64; 3],
    by: Actor,
    session: Option<String>,
) -> Recorded {
    let scope = scope_of(model_key);
    let h = Arc::clone(handle);
    let read = tokio::task::spawn_blocking(move || {
        let model = h.blocking_read();
        let cut = faces_cut_by_plane(
            &model,
            solid,
            origin,
            normal,
            &TessellationParams::default(),
        )
        .map(|c| c.iter().map(|f| face_key(&model, *f)).collect::<Vec<_>>());
        (part_key(&scope, &model, solid), cut)
    })
    .await;
    let (part, cut) = match read {
        Ok((part, Some(cut))) => (part, cut),
        Ok((_, None)) => {
            return Recorded::failed("the section plane cuts nothing the tessellation shows")
        }
        Err(e) => return Recorded::failed(format!("the section's reading task failed: {e}")),
    };
    let newly = state.guidance.newly(&part, &cut, &by, true);
    let n = newly.len();
    match state
        .guidance
        .record_section(&state.audit_log, &part, origin, normal, newly, by, session)
    {
        Ok(()) => Recorded {
            recorded: true,
            reason: None,
            newly: n,
            still_unseen: None,
        },
        Err(e) => Recorded::failed(e),
    }
}

/// Who asked, as the evidence records them: an agent by its declared name, a
/// person by user id -- the policy's own split (`policy::Principal`).
pub(crate) fn actor_of(
    auth: Option<&crate::auth_middleware::AuthInfo>,
    headers: &axum::http::HeaderMap,
) -> Actor {
    let p = crate::policy::Principal::of_request(auth, headers);
    match p.kind {
        crate::policy::PrincipalType::Agent => {
            Actor::Agent(p.agent.unwrap_or_else(|| p.user_id.clone()))
        }
        crate::policy::PrincipalType::Human => Actor::Person(p.user_id),
    }
}

/// The reasoning session a request declares (`X-Roshera-Session`).
pub(crate) fn session_of(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get("x-roshera-session")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The decided process: the latest Process decision's value, when it is a
/// pack tag.
pub(crate) fn process_of(e: &Evidence) -> Option<String> {
    e.latest(DecisionTopic::Process)
        .and_then(|d| d.value.as_str().map(str::to_string))
}

/// A plan is confirmed when a PERSON recorded the process (phase 1).
fn plan_confirmed(e: &Evidence) -> bool {
    e.latest(DecisionTopic::Process)
        .is_some_and(|d| matches!(d.by, Actor::Person(_)))
}

/// The drawn solid of a sheet: its first view's part.
pub(crate) fn solid_of_sheet(drawing: &Drawing) -> Option<u32> {
    drawing.views.first().map(|v| match v.source {
        ViewSource::Part { solid_id, .. } => solid_id,
    })
}

/// The facts of part `part_id` of the model `handle` (scope of `model_key`)
/// with no sheet: its facts read (or found cached) on a blocking thread, its
/// datums as they are now, its evidence, and whether a registered sheet of
/// the same model draws it. Refreshes the part's reading-pack verdicts,
/// which a sheet edit copies. `404` when the part is not in the model.
pub(crate) async fn facts_for_part(
    state: &AppState,
    handle: &Arc<RwLock<BRepModel>>,
    model_key: &ModelKey,
    part_id: u32,
) -> Result<Facts, ApiError> {
    let scope = scope_of(model_key);
    let guidance = Arc::clone(&state.guidance);
    let h = Arc::clone(handle);
    // The process is the part's own decision: the key first, then the facts.
    let part = {
        let model = handle.read().await;
        if model.solids.get(part_id).is_none() {
            return Err(ApiError::solid_not_found(part_id));
        }
        part_key(&scope, &model, part_id)
    };
    let evidence = state.guidance.evidence(&part);
    let process = process_of(&evidence);
    let key = part.clone();
    let pf = tokio::task::spawn_blocking(move || {
        let model = h.blocking_read();
        guidance
            .part_facts(&model, part_id, &key, process.as_deref())
            .map(|p| {
                let mut p = (*p).clone();
                p.datums = part_datums(&model, part_id);
                p
            })
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::KernelError, "the part-facts task failed"))?;
    let has_sheet = state
        .drawings
        .solids_drawn()
        .await
        .contains(&(scope_of(model_key), part_id));
    let facts = Facts {
        part: pf,
        sheet: SheetInputs {
            has_sheet,
            ..SheetInputs::default()
        },
        plan_confirmed: plan_confirmed(&evidence),
        evidence,
        lifecycle: None,
        profile: None,
    };
    if let Ok(book) = state.guidance.book() {
        state
            .guidance
            .set_reading(&part, evaluate(book, &facts, Some(&[READING_PACK])));
    }
    Ok(facts)
}

/// The facts of a sheet: what it and its certificate state (`issues`: its
/// composition issues, with the tools that fix each kind), and the facts of
/// its part FROM THE CACHE ONLY -- a sheet edit never computes part facts
/// (absent until the part is read: a look, a decision or `guidance_status`)
/// -- with its datums read now. Also answers the part key.
pub(crate) async fn facts_for_sheet(
    state: &AppState,
    drawing_id: uuid::Uuid,
    drawing: &Drawing,
    cert: Option<&SheetReadbackCertificate>,
    issues: Vec<IssueRef>,
) -> (Facts, Option<String>) {
    let sheet = sheet_inputs_with(drawing, cert, issues);
    let mut part = None;
    let mut key = None;
    let mut evidence = Evidence::default();
    if let (Some(s), Some((owner, _))) = (
        solid_of_sheet(drawing),
        state.drawings.get_with_owner(&drawing_id),
    ) {
        if let Some(model) = crate::drawing_mgr::resolve_owner_model(state, &owner).await {
            let model = model.read().await;
            if model.solids.get(s).is_some() {
                let k = part_key(&scope_of(&owner), &model, s);
                evidence = state.guidance.evidence(&k);
                let process = process_of(&evidence);
                part = topology_digest(&model, s)
                    .and_then(|d| state.guidance.cached(&k, &d, process.as_deref()))
                    .map(|p| {
                        let mut p = (*p).clone();
                        p.datums = part_datums(&model, s);
                        p
                    });
                key = Some(k);
            }
        }
    }
    (
        Facts {
            part,
            sheet,
            plan_confirmed: plan_confirmed(&evidence),
            evidence,
            lifecycle: None,
            profile: None,
        },
        key,
    )
}
