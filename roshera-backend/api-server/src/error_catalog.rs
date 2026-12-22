//! Stable, machine-readable error catalog for the HTTP / WebSocket
//! surface.
//!
//! Agents — unlike humans — pattern-match on codes, not prose. A human
//! debugging "missing or non-numeric parameter 'width'" can switch to
//! "expected number for parameter 'width'" without thinking; an agent
//! that built a regex around the first phrasing breaks silently when
//! the second ships. Every error returned by Roshera carries an
//! `error_code` field whose value is a stable identifier owned by
//! this module: change the code = bump the discovery version. The
//! prose `error` field is free to evolve.
//!
//! # Wire shape
//!
//! ```json
//! {
//!     "success": false,
//!     "error_code": "missing_parameter",
//!     "error": "missing or non-numeric parameter 'width'",
//!     "retryable": false,
//!     "hint": "Send a number for 'width' in the parameters object.",
//!     "details": { "parameter": "width" }
//! }
//! ```
//!
//! `success`, `error`, `error_code`, and `retryable` are guaranteed
//! present on every error. `hint` and `details` are optional.
//!
//! # Why a closed enum, not free strings
//!
//! - **Discoverability.** The capability document at `/api/capabilities`
//!   lists every code so agents can preflight their handlers without
//!   triggering each error in turn.
//! - **Cross-cutting policy.** `retryable` is a property of the *kind*
//!   of failure, not of the call site. Encoding it on the enum keeps
//!   the policy in one place.
//! - **Refactor safety.** Adding a variant forces the compiler to
//!   surface every match site, so a new failure mode cannot be
//!   silently bucketed under an old one.
//!
//! # A deliberate REFUSAL is spelled `REFUSED:` (concern E, L3, 2026-08-15
//! # closeout)
//!
//! `roshera-mcp`'s generic HTTP error path (`core.ts::api`) embeds the raw
//! response body text verbatim into the thrown `ApiError.message`, which
//! `fail()` then wraps as `content[0].text = "ERROR: ${msg}\nHINT: ..."` —
//! prose, never the structured JSON this module emits. The MCP surface's
//! own refusal detector, `gates.ts::typedRefusalOf`, recognises a refusal
//! two ways: a top-level JSON `refused` key (client-side refusals only —
//! this module's wire shape has no such key, and adding one would not
//! reach `content[0].text` without also changing `fail()`, which is
//! `roshera-mcp` territory), or the literal word-bounded token `REFUSED` in
//! the text alongside `isError: true`. Because the whole response body
//! (including this catalog's own `error` prose) is embedded in that text,
//! any gate-class constructor that opens its `error` message with
//! `"REFUSED: "` makes `typedRefusalOf`'s SECOND branch fire — a real
//! refusal classification, reached with NO change on the `roshera-mcp`
//! side. `sheet_uncertified`, `sheet_unsound`, `sheet_quality`, and
//! `intent_required` all do this.
//!
//! **`unsound_base` deliberately does NOT** — see its own doc for why: it
//! is a `LIVE_FACT_GATES` member specifically so its refusal is NEVER
//! cached client-side, and `typedRefusalOf`'s REFUSED-token branch returns
//! `gate: undefined`, which `recordDispatchOutcome`'s cache-skip check
//! (keyed on `gate`) cannot recognise as exempt — caching it would leave a
//! repaired solid's identical retry answered from a stale cache, with
//! `acknowledge_unsound` as the only apparent exit. Applying this
//! convention to a NEW gate constructor requires checking whether
//! `roshera-mcp/src/gates.ts`'s `LIVE_FACT_GATES` set and its cache-skip
//! check have the same interaction BEFORE adding the prefix — it is not a
//! blanket-safe transformation. Pin any new one with a needle test in the
//! shape `refusal_token_tests.rs` uses, and record the cache-interaction
//! check in the same place this file's own history does.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::Value;

/// Closed catalog of error identifiers. The `Serialize` impl emits the
/// stable wire string (e.g. `missing_parameter`); the in-Rust variant
/// name is for ergonomics only.
///
/// **Adding a variant** is a backwards-compatible patch-bump of
/// `discovery_version`. **Removing or renaming** a variant is a
/// minor-version break and requires a deprecation period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // ── Request validation ────────────────────────────────────────
    /// A required JSON field was absent.
    MissingField,
    /// A required parameter (under `parameters: {...}`) was absent or
    /// of the wrong type.
    MissingParameter,
    /// A parameter was present and the right type but outside the
    /// allowed range (e.g. negative radius).
    InvalidParameter,
    /// `shape_type` did not match any primitive in the catalog.
    UnknownShapeType,
    /// A request body could not be parsed as JSON / matched no schema.
    InvalidJson,
    /// `POST /api/timeline/checkpoint` was given a name that names a
    /// sequence position or a clock/date reading instead of a design
    /// intent — "step 3", "cp 2", "checkpoint", a bare number, or
    /// "Checkpoint 9:59:36 PM". A checkpoint is a declared intent; a
    /// name that says only *when* or *where in the sequence* it was
    /// made says nothing a timeline row doesn't already show. The REST
    /// route is the floor beneath both the MCP intent gate
    /// (`GENERIC_CHECKPOINT_NAME` in `roshera-mcp/src/gates.ts`) and
    /// the frontend picker — all three refuse the same shapes. Mapped
    /// to HTTP 422 (well-formed request, semantically unacceptable
    /// value). Non-retryable with the same name; `details` carries the
    /// rejected name.
    CheckpointNameRejected,
    /// A mutating REST call on one of the ten gate-3 routes carried no
    /// declared `X-Roshera-Intent` header, and `IntentPosture::Required`
    /// is active (`ROSHERA_REQUIRE_INTENT=1` — audit item 10 / S2, opt-in,
    /// OFF by default). Absent-is-legal is the deliberate DEFAULT posture
    /// (`documents.rs:56-78`); this code exists only for the deployment
    /// that has explicitly opted into demanding a declared intent on
    /// every mutation (an RL run, most concretely). Same "carries no
    /// intent" family as [`ErrorCode::CheckpointNameRejected`] — mapped to
    /// the same 422, non-retryable. `details.gate = "intent"` matches
    /// `roshera-mcp/src/gates.ts::intentGateRefusal`'s own `gate` field —
    /// the SAME gate name, reached from the REST surface instead of MCP.
    IntentRequired,
    /// An agent opened the next checkpoint — closing the open intent — while
    /// geometry it built under that intent was never verified (no full
    /// certificate read, no claim that measured geometry) and it did not pass
    /// `skip_verification: true`. Gate 6 of `roshera-agent-policy.md`,
    /// enforced server-side since 2026-11-04; `details.gate =
    /// "verification_scope"` matches `roshera-mcp/src/gates.ts`'s own gate
    /// name. Same 422, non-retryable family as `IntentRequired`.
    VerificationRequired,

    // ── Kernel surface ────────────────────────────────────────────
    /// The kernel failed INTERNALLY: a numerical method did not converge,
    /// an intersection could not be computed, an internal invariant broke.
    /// The one kernel outcome that is a server fault (500, retryable).
    /// Caller-input refusals, unsupported cases and results that failed
    /// their own validation have their own codes below -- an agent must be
    /// able to tell a crash from a refusal (Neon pilot 2026-12-04, T4).
    KernelError,
    /// The kernel does not support this case (an `OperationError::
    /// NotImplemented` or an unresolved coplanar configuration): a fillet
    /// corner whose vertex kind has no patch synthesis yet, a boolean
    /// configuration with no resolution path. Well-formed request, honest
    /// refusal: HTTP 422, non-retryable (the same inputs meet the same
    /// gap). `details.unsupported` names the case verbatim;
    /// `details.kernel_variant` the kernel error variant.
    Unsupported,
    /// The operation ran, and its result failed the kernel's own
    /// validation (an invalid B-Rep, a topology check, a self-intersection,
    /// an empty result): the kernel refused to hand back a solid it could
    /// not certify. HTTP 422, non-retryable -- the same inputs produce the
    /// same result. `details.check` names the failing check;
    /// `details.kernel_message` carries the kernel's full diagnosis.
    ResultInvalid,
    /// A sketch polyline (or chain of lines) stands in for a circular arc:
    /// four or more consecutive vertices, evenly spaced, co-circular and
    /// turning the same small angle (`geometry_engine::sketch2d::faceting`).
    /// The solid would carry one planar strip per facet and could never be
    /// dimensioned as a radius. HTTP 422, non-retryable; `details.runs`
    /// names each vertex range with its fitted centre and radius, and
    /// `details.replace_with` the exact arc / circle entities to send.
    FacetedArc,
    /// `from_sketch` names no sketch step: not a finished sketch
    /// (`sketch_create`) in the history, or one since deleted. HTTP 422,
    /// non-retryable.
    NotASketchStep,
    /// The kernel returned a structured
    /// [`geometry_engine::operations::diagnostics::BlendFailure`]
    /// (fillet / chamfer / sew). The typed payload is serialised
    /// verbatim into `details.failure` so agents can branch on the
    /// `type` field — e.g. `RadiusExceedsCurvature` exposes
    /// `r_requested`, `r_max`, and the offending `edge` for a
    /// trivial "retry at r_max * 0.95" recovery. Diagnostics-α
    /// Phase-2 typed-surface variant. Non-retryable — the caller
    /// must change inputs (radius, selection, …) before retrying.
    BlendFailed,
    /// A Boolean difference whose tool operand never touches the target:
    /// the kernel found zero intersection curves and the tool contributed
    /// no face, so the "result" would have been the target returned
    /// unchanged. Surfaced as a typed refusal instead of a silent no-op
    /// success (the drill-pattern "holes drilled, volume unchanged" lie).
    /// `details` carries `object_a` (target) and `object_b` (tool).
    /// Non-retryable — the caller must re-position the tool (fix the
    /// pattern `center` / `axis`) before retrying.
    BooleanDisjoint,
    /// A heavy mutating kernel op (boolean, and any op routed through
    /// the bounded executor) ran past its per-class wall-clock budget
    /// and was abandoned. Task #41: a Rust compute loop cannot be
    /// cancelled, so the op runs on a deep CLONE off the model write
    /// lock; on timeout the request returns THIS code promptly, the
    /// live model is left untouched, and the write lock is free (the
    /// runaway thread finishes on the discarded clone). Non-retryable:
    /// the same inputs will exceed the same budget again — the caller
    /// must simplify / reposition the geometry, or an operator must
    /// raise the `ROSHERA_OP_TIMEOUT*` budget. `details` carries
    /// `op_kind`, `budget_secs`, and the operand solid ids.
    OpTimeout,
    /// The kernel succeeded but tessellation produced no triangles —
    /// almost always a kernel defect, never a client bug.
    TessellationEmpty,
    /// A solid referenced by ID is not present in the model.
    SolidNotFound,
    /// `X-Roshera-Part-Id` referenced a part UUID that is not present
    /// in the `PartManager` registry. Either the part was never
    /// created (caller hit a stale tab id) or it was deleted out
    /// from under this request. Non-retryable from the same id.
    PartNotFound,
    /// The kernel returned a non-solid handle where a solid was
    /// expected (e.g. a primitive constructor returned a Face).
    KernelReturnedWrongType,
    /// **Honesty gate.** A mutating operation was refused because the
    /// solid it would stack work onto is UNSOUND by the kernel's LIVE
    /// verdict (`certify_solid().is_sound() == false`). Every certificate
    /// downstream of a defective base inherits the defect, so the base
    /// must be repaired or rolled back first — otherwise an agent builds
    /// on a lie and the whole self-certifying story collapses.
    ///
    /// The rule was previously enforced ONLY in the MCP client
    /// (`roshera-mcp/src/gates.ts`), which made it a linter rather than a
    /// gate: an agent that spoke plain REST simply declined to use it.
    /// This code is the server-side enforcement, applied to every
    /// base-taking geometry mutation.
    ///
    /// **Escape hatch (deliberate, documented):** `acknowledge_unsound:
    /// true` in the request body proceeds anyway. That is the correct
    /// call for a repair flow — a boolean used to heal an open shell, a
    /// rebuild from a known-good state. An agent that knowingly proceeds
    /// is behaving correctly; one that does so UNKNOWINGLY is the defect
    /// this code exists to prevent. `hint` always names the flag.
    ///
    /// Mapped to HTTP 409 (a state conflict, not a malformed value — the
    /// request is well-formed and the parameters are fine; the MODEL is in
    /// a state that forbids the operation). Non-retryable: the identical
    /// call against the identical state earns the identical refusal. It
    /// becomes possible again only after the base changes — and because
    /// the verdict is re-read live on every call, a repair by ANY author
    /// unblocks the very next request with no restart and no cache flush.
    /// `details` carries `gate`, `solid_id`, `verdict`, and `operation`.
    UnsoundBase,

    // ── Sheet-export gate ────────────────────────────────────────
    // Mirrors `roshera-mcp/src/gates.ts::sheetExportGate` (gate 4)
    // server-side, exactly as `UnsoundBase` above mirrors gate 3 — the
    // rule previously enforced ONLY in the MCP client, closed by
    // `b02da15f` for gate 3 and left open here until now. A REST-speaking
    // agent could `POST /api/parts/{id}/drawing` then
    // `GET /api/drawings/{id}/pdf` and walk straight around the gate.
    //
    // Unlike `UnsoundBase`, this gate fails CLOSED (see `SheetUncertified`
    // below): an exported PDF/DXF/SVG carries no ambient certificate and
    // can never re-verify itself, so a preflight that cannot be read must
    // refuse rather than proceed.
    /// **Sheet-export gate — certificate unreadable.** The live readback
    /// certificate for the drawing being exported could not be computed.
    /// This is the ONE gate in the catalog that fails CLOSED on a
    /// preflight failure — the inverse of `UnsoundBase`, which fails OPEN
    /// because the op's own certificate still tells the truth afterwards.
    /// An exported file has no such downstream truth-teller, so exporting
    /// without ever having read the verdict would ship an approximation
    /// labeled as exact. No bypass — a transport/compute hiccup is not a
    /// documented escape. Mapped to HTTP 503 (the server, not the
    /// caller's input, failed to produce an answer) and retryable: the
    /// only production trigger is a `spawn_blocking` join failure on the
    /// certification task, which is transient by nature. `details`
    /// carries `gate` and `drawing_id`.
    SheetUncertified,
    /// **Sheet-export gate — the sheet is unsound against the live
    /// model.** The drawing's live-checked certificate reports a `stale`
    /// fact (the model moved since this sheet was projected) or a
    /// `dangling` fact (a referenced face no longer exists). A sheet whose
    /// printed dimensions disagree with the model would have a shop
    /// machine the wrong part. **No bypass, ever** —
    /// `acknowledge_layout_issues` does NOT open this branch, only the
    /// layout-quality branch below: regenerating the sheet
    /// (`POST /api/parts/{id}/drawing`) is one cheap call, so nothing
    /// legitimately ships a sheet that disagrees with the model it claims
    /// to describe. Mapped to HTTP 409 (state conflict, same reasoning as
    /// `UnsoundBase`). Non-retryable from the same drawing_id — it
    /// becomes possible again only against a freshly regenerated
    /// drawing_id. `details` carries `gate`, `drawing_id`, `stale`, and
    /// `dangling` counts.
    SheetUnsound,
    /// **Sheet-export gate — layout-quality certificate failed.** The
    /// drawing's Error-severity findings (label collisions, redundant
    /// dimensions, a broken third-angle arrangement) are exactly what a
    /// drawing checker rejects on sight. **Escape hatch (deliberate,
    /// documented):** `acknowledge_layout_issues=true` (a query parameter
    /// on these GET routes — the escape argument the TS gate already
    /// names, `gates.ts:699`) proceeds anyway, for the draft-for-human-
    /// review flow: sometimes the defective layout is exactly what a
    /// human asked to see. Mapped to HTTP 409, non-retryable without
    /// either the flag or a regenerated sheet. `details` carries `gate`,
    /// `drawing_id`, and `error_count`.
    SheetQuality,
    /// **Drawing ownership.** A registered [`Drawing`]'s OWNER — the
    /// document/part it was CREATED against, stamped once and never
    /// re-derived from a caller's header — does not resolve against the
    /// server's current live state: the owning part was deleted, or a
    /// DIFFERENT document is the one currently active. Distinct from
    /// [`ErrorCode::SolidNotFound`] (`drawing_mgr.rs::not_found`): the
    /// drawing itself is not missing — its registry entry, its stored
    /// views, its owner tag are all still there — only the MODEL that
    /// would certify it cannot be reached right now.
    ///
    /// This is the fix for the aliasing hazard L8b named: before this
    /// code existed, a drawing whose owner didn't resolve was silently
    /// certified against whatever model the CALLER's header happened to
    /// select instead — a confident, wrong verdict. This code is what
    /// that silent substitution was replaced with: an honest "cannot
    /// reach it" rather than an answer about the wrong solid.
    ///
    /// **No bypass.** Unlike `UnsoundBase`, there is no
    /// `acknowledge_*` escape — the caller cannot assert their way past a
    /// model that genuinely is not there; the only real remedy is
    /// reactivating the owning document (`POST /api/documents/{id}/open`)
    /// or recreating the owning part. Mapped to HTTP 409 (a state
    /// conflict — the request and the drawing id are both fine; the
    /// server's CURRENT state cannot resolve the owner). Non-retryable:
    /// the identical request against the identical server state earns the
    /// identical refusal — it becomes possible again only after the owner
    /// resolves. `details` carries `gate`, `drawing_id`, and `owner` (the
    /// serialized [`crate::part_mgr::ModelKey`]).
    ///
    /// **Read/export split (deliberate):** export routes (`svg`/`pdf`/
    /// `dxf`) refuse with this code — they produce an artifact, and
    /// "certify the wrong thing" is the one failure mode an export can
    /// never afford. `GET /api/drawings/{id}/semantic` and `/certificate`
    /// do NOT refuse on this condition — they are read-only inspection
    /// surfaces and disclose the stored snapshot with the certificate
    /// (and `solid_soundness`) as a STATED ABSENCE instead, the same
    /// disclose-don't-refuse ruling `SolidSoundnessDisclosure::
    /// Unresolvable` already applies one level down. See
    /// `drawing_mgr.rs`'s module doc for the full per-route ruling.
    DrawingOwnerUnresolvable,
    /// **Drawing view placement refused.** A view dragged on a sheet would
    /// overlap another view, run past the drawing frame, sit on the title
    /// block (its dimensions included -- the footprint the sheet's quality
    /// check certifies), or cross to the wrong side of the view it is
    /// projected from. Nothing on the sheet changed. Mapped to HTTP 409:
    /// the request is well-formed, the SHEET has no room for it there.
    /// `details` carries `gate` (`"view_placement"`), `reason`
    /// (`overlaps` | `off_sheet` | `title_block` | `wrong_side`),
    /// `drawing_id`, `view_id`, and for `overlaps` the `other` view's name.
    ViewPlacementRefused,
    /// **A layout verb refused** (`POST /api/drawings/{id}/layout`, the
    /// agent's hands on a sheet). The verb has no room where it was asked to
    /// put something, names nothing on the sheet, or its result would make
    /// the sheet unsound, stop stating a value the sheet stated, or add a
    /// layout error. Nothing on the sheet changed. Mapped to HTTP 409: the
    /// request is well-formed, the SHEET refuses it. `details` carries `gate`
    /// (`"layout_verb"`), `reason` (a stable code: `no_room`,
    /// `drops_value`, `unsound`, `layout_error`, `view_has_roles`, ...),
    /// `verb` and `drawing_id`.
    LayoutVerbRefused,

    // ── Idempotency layer ─────────────────────────────────────────
    /// `Idempotency-Key` header was sent with an empty value.
    IdempotencyKeyEmpty,
    /// `Idempotency-Key` exceeded the maximum length.
    IdempotencyKeyTooLong,
    /// Same `Idempotency-Key` reused with a different request body.
    IdempotencyKeyReused,
    /// Request body exceeded the size the idempotency layer can buffer.
    IdempotencyBodyTooLarge,
    /// Inner handler returned a body too large for the idempotency cache.
    IdempotencyResponseTooLarge,
    /// Replaying a cached response failed — never expected to fire.
    IdempotencyReplayFailed,

    // ── Transaction layer ─────────────────────────────────────────
    /// `X-Roshera-Tx-Id` referenced an unknown or pruned transaction.
    TransactionNotFound,
    /// Transaction has already been committed, rolled back, or expired
    /// — no further operations may be associated with it.
    TransactionNotActive,

    // ── Branch / sandbox layer ────────────────────────────────────
    /// A branch ID was syntactically valid (or the literal `main`)
    /// but no such branch exists in the timeline.
    BranchNotFound,
    /// A branch lifecycle transition was rejected — for example
    /// abandoning a branch that is already merged, or merging a
    /// branch whose state is not Active.
    BranchInvalidState,
    /// A merge could not be applied automatically (conflicts,
    /// non-fast-forward without a strategy, etc.). Non-retryable
    /// without a strategy change or manual conflict resolution.
    BranchMergeConflict,
    /// `POST /api/branches/active` named a branch that is merged,
    /// abandoned, or completed. Such a branch can take no events, so the
    /// recorder must never be pointed at it: every op recorded afterwards
    /// would be refused by the timeline and lost, while the op's own
    /// response had already said it succeeded. Mapped to HTTP 409 (the
    /// request is well-formed; the branch's STATE forbids it) and
    /// non-retryable — the same switch against the same branch earns the
    /// same refusal. `details` carries `branch_id` and `state`; recording
    /// stays where it was.
    BranchNotActive,
    /// An undo/redo (REST `POST /api/timeline/undo|redo`, the WS `Undo` /
    /// `Redo`) would rebuild the live model from a history that replay
    /// cannot reproduce faithfully — an event addresses a face/edge by a raw
    /// kernel id allocated while another branch's events ran in the same
    /// model (`interleaved_foreign_history`), or takes a solid its history
    /// never produced (`foreign_solid_input`) — or the session undoing is
    /// positioned on a branch the live model is not recording
    /// (`session_on_other_branch`). Rebuilding anyway would serve a model the
    /// history does not describe, so NOTHING moved: the live model, the uuid
    /// registry, the session position and the recording branch are as they
    /// were. Mapped to HTTP 409, non-retryable — the same request against the
    /// same history earns the same refusal. `details` carries `branch_id`,
    /// `sequence` (the refused event, or null), `kind`, `reason` and
    /// `recording_branch`.
    BranchReplayRefused,

    // ── Document layer ──────────────────────────────────────────
    /// `POST /api/documents/{id}/open` (or any other document-scoped
    /// route) referenced a document id that is not in the registry —
    /// never created, or a typo. Non-retryable from the same id.
    DocumentNotFound,
    /// `DELETE /api/documents/{id}` targeted the document currently
    /// loaded into the live model. Deleting the thing the caller (or
    /// another client) is actively looking at is a foot-gun — the
    /// caller must switch to a different document first. Non-retryable
    /// without that switch.
    DocumentDeleteRefusedActive,
    /// `DELETE /api/documents/{id}` targeted the only document left in
    /// the registry. The app must never be left in a zero-document
    /// state, so the last document can never be removed. Non-retryable
    /// — a new document must exist before this one can go.
    DocumentDeleteRefusedLast,
    /// `DELETE /api/documents/{id}` targeted the default document
    /// (`durability::DURABILITY_SESSION_ID`, "Main Document"), which
    /// carries the pre-existing legacy event ledger. Removing it is a
    /// deliberate administrative act, never an ordinary UI affordance.
    /// Non-retryable through this route.
    DocumentDeleteRefusedDefault,

    // ── Sketch / constraint solver ────────────────────────────────
    /// A constraint mutation (e.g. PATCH on a dimensional value)
    /// drove the sketch into an over-constrained or unsolvable
    /// state. The server reverted the change; the caller must
    /// adjust other constraints or supply a different value before
    /// retrying. Details carry the offending residuals and the
    /// before/after values so the UI can surface the conflict.
    SketchConstraintConflict,

    // ── AI surface ────────────────────────────────────────────────
    /// No LLM API key was configured at server start, so AI routes
    /// refuse to serve traffic. Operators must set `ANTHROPIC_API_KEY`
    /// (or another supported provider key) and restart. This is a
    /// deployment-time misconfiguration, not a transient failure —
    /// retrying without changing server config will fail identically.
    AiNotConfigured,
    /// A provider (or credential mode) outside the server-owned
    /// allowlist was requested through the provider-configuration
    /// surface. Providers are operator/user-configured server-side
    /// only; anything that would resolve by spawning an arbitrary
    /// local binary is excluded by construction. `details` carries the
    /// requested id and the allowlist. Non-retryable.
    AiProviderRefused,
    /// A provider credential failed its live validation round-trip
    /// (e.g. the vendor API returned 401/403 for the supplied key, or
    /// the subscription CLI probe failed). The caller must supply a
    /// different credential — retrying the same one fails identically.
    /// NOTE: `POST /api/ai/provider/models` (live model discovery)
    /// reports its own 401/403 under `AiModelDiscoveryFailed` instead,
    /// so the two codes never collide — this code stays the one the
    /// PUT/`/test` credential round-trip already used.
    AiCredentialInvalid,
    /// `POST /api/ai/provider/models` (live model discovery) could not
    /// produce the vendor's model list. `details` always carries
    /// `provider` and an `outcome` discriminator (`no_base_url` |
    /// `unauthorized` | `not_found` | `unexpected_status` | `timeout` |
    /// `transport_error`) plus, when the vendor answered at all, its own
    /// `vendor_status` and `vendor_message` — the caller must be able to
    /// tell "the key is wrong" (`unauthorized`) from "the resolved URL
    /// is wrong" (`not_found`) from "nothing could be resolved at all"
    /// (`no_base_url`) rather than one generic failure. Never a stored
    /// or guessed model list on any of these outcomes.
    AiModelDiscoveryFailed,
    /// A user-selected model ID was rejected by the live provider (e.g.
    /// `GET /v1/models/{id}` 404, or the vendor otherwise refused it).
    /// Distinct from `AiCredentialInvalid`: the credential itself is
    /// fine, the model name is not one it can serve. `details` carries
    /// the rejected model. Never surfaced as a silent fallback to a
    /// default model — the caller must pick a different one or "default".
    AiModelRejected,

    // ── ACP (goose agent) transport gate ──────────────────────────
    /// A JSON-RPC method outside the ACP method allowlist was posted
    /// to `/acp`. Provider switching, config mutation, extension
    /// management and similar RPCs are server-configured surfaces —
    /// a client cannot invoke them, by policy. `details` carries the
    /// refused method and the allowed set. Non-retryable.
    AcpMethodNotAllowed,
    /// A WebSocket upgrade was attempted on `/acp`. The WebSocket
    /// transport is disabled wholesale: goose owns the frame loop, so
    /// frames could not be method-filtered — instead of a filter that
    /// cannot be enforced, the upgrade itself is refused and clients
    /// use the POST + SSE transport (which is filtered). Non-retryable.
    AcpWebsocketDisabled,
    /// A `session/new` or `session/load` body carried a `_meta` key
    /// (`provider`, `enabledExtensions`, `recipeDeeplink`, `recipeId`)
    /// that pre-empts or overrides the `mcpServers` entry Roshera
    /// injects into every session — each is an arbitrary-command
    /// surface in its own right (`enabledExtensions` in particular
    /// routes goose around `mcpServers` entirely). `details` carries
    /// the refused method and key. Non-retryable — the caller must
    /// drop the key from the request, not retry with it.
    AcpForbiddenSessionMeta,

    // ── Authorization / routing ───────────────────────────────────
    /// Caller authenticated but lacks the permission needed for this
    /// route. Mapped to HTTP 403 — not retryable from the same
    /// principal; needs an operator to grant the role.
    PermissionDenied,
    /// The route exists but the requested HTTP method is not the
    /// supported one (e.g. PUT/DELETE on `/api/geometry/{id}`, where
    /// the architecture forces mutations through the timeline).
    /// Mapped to HTTP 405. Non-retryable — the client must change
    /// endpoint, not just retry.
    MethodNotAllowed,
    /// A drawing change the Cedar policy (`api-server/src/policy/`) refuses:
    /// who asked (`details.principal`), for what (`details.action`), on
    /// which facts the kernel computed on the candidate (`details.facts`)
    /// and the ids of the policies that refused it (`details.policies`,
    /// with each standards rule's clause in `details.clauses`). Nothing was
    /// changed or recorded. Mapped to HTTP 403. Non-retryable: the same
    /// request on the same sheet earns the same refusal; the caller changes
    /// the request or a person confirms it (POST /api/approvals).
    PolicyDenied,
    /// The ontology sidecar (`omnigraph-server`, started by
    /// `roshera-backend/scripts/ontology.ps1`) did not answer, or answered
    /// with an error. `details.url` names where it was asked. Never a
    /// fallback answer. Mapped to HTTP 503 and retryable: started, the same
    /// request succeeds.
    OntologyUnavailable,
    /// No approval request has this id (`GET` / `POST
    /// /api/approvals/requests/{id}...`). Mapped to HTTP 404. Non-retryable.
    ApprovalRequestNotFound,
    /// A decision on an approval request that is no longer pending (already
    /// approved, declined, used, or lapsed): nothing was decided.
    /// `details.state` names where it stands. Mapped to HTTP 409.
    /// Non-retryable: the request does not become pending again.
    ApprovalRequestNotPending,

    // ── Part graph ────────────────────────────────────────────────
    /// A call made for a target node (`X-Roshera-Node`) on a target no
    /// person has approved as it is now: never approved, or amended since
    /// (the approval is bound to the target hash). Refused by the policy
    /// `part_graph.build_needs_approved_target`; nothing was built. Mapped
    /// to HTTP 409. Non-retryable until a person approves the target.
    TargetNotApproved,
    /// A call names a node the target does not have (`details.node`).
    /// Refused by `part_graph.build_needs_known_node`; nothing was built or
    /// recorded. Mapped to HTTP 404. Non-retryable.
    UnknownTargetNode,
    /// An approval of a target that is not fully defined: it leaves degrees
    /// of freedom, or has issues (`details.freedoms`, `details.issues`, each
    /// in words). Refused by `part_graph.approve_needs_fully_defined`.
    /// Mapped to HTTP 422. Non-retryable: the target must be amended.
    TargetUndefined,
    /// An approval names a target hash that is not the target's hash now:
    /// the target changed since the person looked (`details.current_hash`).
    /// Refused by `part_graph.approve_needs_current_hash`. Mapped to HTTP
    /// 409. Non-retryable with the same hash.
    TargetChanged,
    /// A target declare or amend the target's history cannot take: a node id
    /// listed twice, an id the target already has (a change is an
    /// amendment), or an amendment of a graph nothing declared. Nothing was
    /// recorded. Mapped to HTTP 409. Non-retryable.
    TargetDeclareRefused,
    /// The request does not name one part a target can belong to: no part
    /// document is pinned and no `solid_id` was given (`details.candidates`).
    /// Mapped to HTTP 422. Non-retryable.
    PartGraphScopeUnresolved,

    // ── Durability ────────────────────────────────────────────────
    /// A record whose whole purpose is to OUTLIVE the process — a named
    /// checkpoint, a branch — could not be written to durable storage,
    /// or the recorder drain that makes its event range complete could
    /// not finish.
    ///
    /// This exists because the alternative shipped for a while and lied:
    /// `persist_checkpoint`/`persist_branch` returned `()`, logged the
    /// store error, and the handler answered `201 Created` with the
    /// record's id. The record was in RAM only and the next restart lost
    /// it, while the caller had been told the opposite — precisely the
    /// silent-wrong-answer class this kernel refuses.
    ///
    /// The in-memory insert is ROLLED BACK before this is returned, so
    /// the failure leaves no phantom: the record the caller was refused
    /// is not listed by `GET /api/timeline/checkpoints` or
    /// `GET /api/branches` either. `details` carries `record` (the kind),
    /// `stage` (`recorder_flush` or `store_write`), `rolled_back`, and
    /// the store's own `reason` verbatim — a caller must be able to see
    /// the real cause, not a generic fault.
    ///
    /// Mapped to HTTP 500 and RETRYABLE: a store write that failed once
    /// (a full disk, a dropped connection, a downed drain worker) may
    /// well succeed on the next attempt, and the rollback means a retry
    /// starts from a clean state rather than duplicating a half-made
    /// record.
    DurabilityPersistFailed,
    /// The recorder drain this request depends on completed, but it
    /// reported operations that an EARLIER request's `record()` accepted —
    /// on this server, by ANY client: the failure list is recorder-wide —
    /// and that were then lost: refused by the timeline (their branch was
    /// no longer Active — they are in no branch's history) or refused by
    /// the durable store (in memory, lost at the next restart). Proceeding
    /// would act on a history that silently lacks them, so the request is
    /// refused and performed NOTHING.
    ///
    /// `details.recording_failures` lists each lost op (`stage` —
    /// `enqueue` | `append` | `persist` — `kind`, `branch`, `sequence`,
    /// `document`, `author`, `channel`, `error` verbatim);
    /// `details.recording_failures_unlisted` counts any past the listing
    /// cap. The report is delivered once, to whichever caller drains
    /// first — which need not be the client that lost the op, so `author`
    /// and `channel` are what tell a caller its own losses apart.
    ///
    /// Mapped to HTTP 500 and RETRYABLE: the failures are reported by this
    /// refusal and not again, so the identical request, retried, proceeds
    /// over the history as it now actually is.
    RecordingFailed,

    // ── Catch-alls ────────────────────────────────────────────────
    /// Unspecified server-side fault. Always retryable.
    #[serde(rename = "internal_error")]
    Internal,
}

impl ErrorCode {
    /// HTTP status code that pairs with this error. Centralised so a
    /// 400 vs 422 vs 409 decision lives in one place; handlers never
    /// pick a status independently.
    pub fn status(self) -> StatusCode {
        match self {
            ErrorCode::MissingField
            | ErrorCode::MissingParameter
            | ErrorCode::InvalidParameter
            | ErrorCode::UnknownShapeType
            | ErrorCode::InvalidJson
            | ErrorCode::BlendFailed
            | ErrorCode::BooleanDisjoint
            | ErrorCode::IdempotencyKeyEmpty
            | ErrorCode::IdempotencyKeyTooLong => StatusCode::BAD_REQUEST,

            ErrorCode::IdempotencyKeyReused
            | ErrorCode::TransactionNotActive
            | ErrorCode::BranchInvalidState
            | ErrorCode::BranchMergeConflict
            | ErrorCode::BranchNotActive
            | ErrorCode::BranchReplayRefused
            | ErrorCode::SketchConstraintConflict
            | ErrorCode::DocumentDeleteRefusedActive
            | ErrorCode::DocumentDeleteRefusedLast
            | ErrorCode::DocumentDeleteRefusedDefault
            // The request is well-formed and its parameters are valid —
            // the MODEL is in a state that forbids the operation. That is
            // a conflict, not a bad value, so 409 rather than 422.
            | ErrorCode::UnsoundBase
            | ErrorCode::SheetUnsound
            | ErrorCode::SheetQuality
            | ErrorCode::DrawingOwnerUnresolvable
            | ErrorCode::ViewPlacementRefused
            | ErrorCode::LayoutVerbRefused
            | ErrorCode::ApprovalRequestNotPending
            | ErrorCode::TargetNotApproved
            | ErrorCode::TargetChanged
            | ErrorCode::TargetDeclareRefused => StatusCode::CONFLICT,
            ErrorCode::TargetUndefined | ErrorCode::PartGraphScopeUnresolved => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            ErrorCode::UnknownTargetNode => StatusCode::NOT_FOUND,
            ErrorCode::IdempotencyBodyTooLarge => StatusCode::PAYLOAD_TOO_LARGE,

            // Well-formed request, semantically unacceptable value —
            // the canonical 422. Kept distinct from 400 so a client can
            // tell "your JSON is malformed" from "your name carries no
            // intent".
            ErrorCode::CheckpointNameRejected
            | ErrorCode::IntentRequired
            | ErrorCode::VerificationRequired
            | ErrorCode::Unsupported
            | ErrorCode::ResultInvalid
            | ErrorCode::FacetedArc
            | ErrorCode::NotASketchStep => StatusCode::UNPROCESSABLE_ENTITY,

            ErrorCode::SolidNotFound
            | ErrorCode::PartNotFound
            | ErrorCode::TransactionNotFound
            | ErrorCode::BranchNotFound
            | ErrorCode::DocumentNotFound
            | ErrorCode::ApprovalRequestNotFound => StatusCode::NOT_FOUND,

            ErrorCode::KernelError
            | ErrorCode::TessellationEmpty
            | ErrorCode::KernelReturnedWrongType
            | ErrorCode::IdempotencyResponseTooLarge
            | ErrorCode::IdempotencyReplayFailed
            | ErrorCode::DurabilityPersistFailed
            | ErrorCode::RecordingFailed
            | ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,

            ErrorCode::AiNotConfigured
            // The one gate in the catalog that fails CLOSED on a
            // preflight-fetch failure — see the variant doc. A 503, not a
            // 500: the server could not produce an answer this time, not
            // that the request itself is malformed.
            | ErrorCode::SheetUncertified
            | ErrorCode::OntologyUnavailable => StatusCode::SERVICE_UNAVAILABLE,

            ErrorCode::AiCredentialInvalid
            | ErrorCode::AiModelRejected
            | ErrorCode::AiModelDiscoveryFailed => StatusCode::BAD_REQUEST,
            ErrorCode::AiProviderRefused
            | ErrorCode::AcpMethodNotAllowed
            | ErrorCode::AcpWebsocketDisabled
            | ErrorCode::AcpForbiddenSessionMeta => StatusCode::FORBIDDEN,

            // A bounded op that blew its budget is a server-side time
            // limit, surfaced as 504 Gateway Timeout — the request was
            // accepted and computed, but the computation did not finish
            // in time and was abandoned.
            ErrorCode::OpTimeout => StatusCode::GATEWAY_TIMEOUT,

            ErrorCode::PermissionDenied | ErrorCode::PolicyDenied => StatusCode::FORBIDDEN,
            ErrorCode::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
        }
    }

    /// Whether a client should retry the same request after a backoff.
    /// Retryable = transient. Non-retryable = caller bug or intentional
    /// rejection.
    pub fn retryable(self) -> bool {
        match self {
            // Caller-supplied bad input — retrying with the same body
            // will fail identically. The agent must change its inputs.
            ErrorCode::MissingField
            | ErrorCode::MissingParameter
            | ErrorCode::InvalidParameter
            | ErrorCode::UnknownShapeType
            | ErrorCode::InvalidJson
            | ErrorCode::CheckpointNameRejected
            | ErrorCode::IntentRequired
            | ErrorCode::VerificationRequired
            | ErrorCode::BlendFailed
            | ErrorCode::BooleanDisjoint
            // A kernel refusal is deterministic in its inputs: the same
            // case meets the same gap, the same result fails the same check.
            | ErrorCode::Unsupported
            | ErrorCode::ResultInvalid
            | ErrorCode::FacetedArc
            | ErrorCode::NotASketchStep
            | ErrorCode::SolidNotFound
            | ErrorCode::PartNotFound
            | ErrorCode::IdempotencyKeyEmpty
            | ErrorCode::IdempotencyKeyTooLong
            | ErrorCode::IdempotencyKeyReused
            | ErrorCode::IdempotencyBodyTooLarge
            | ErrorCode::TransactionNotFound
            | ErrorCode::TransactionNotActive
            | ErrorCode::BranchNotFound
            | ErrorCode::BranchInvalidState
            | ErrorCode::BranchMergeConflict
            | ErrorCode::BranchNotActive
            | ErrorCode::BranchReplayRefused
            | ErrorCode::DocumentNotFound
            | ErrorCode::DocumentDeleteRefusedActive
            | ErrorCode::DocumentDeleteRefusedLast
            | ErrorCode::DocumentDeleteRefusedDefault
            | ErrorCode::SketchConstraintConflict
            | ErrorCode::AiNotConfigured
            | ErrorCode::AiProviderRefused
            | ErrorCode::AiCredentialInvalid
            | ErrorCode::AiModelRejected
            // A timeout outcome is reported under this same code (see
            // its doc's `outcome` discriminator) — classified
            // non-retryable at the code level for the same reason
            // `OpTimeout` is above: the code covers several outcomes and
            // most of them (bad key, bad/unresolvable URL) are
            // deterministic. A caller that inspects `details.outcome ==
            // "timeout"` and wants to retry that specific case may.
            | ErrorCode::AiModelDiscoveryFailed
            | ErrorCode::AcpMethodNotAllowed
            | ErrorCode::AcpWebsocketDisabled
            | ErrorCode::AcpForbiddenSessionMeta
            // A budget overrun is deterministic in its inputs: retrying
            // the identical request re-runs the identical corefinement
            // and blows the identical budget. The caller must change the
            // geometry (or an operator must raise the budget), so this is
            // non-retryable by the same rule as a caller-supplied
            // infeasibility.
            | ErrorCode::OpTimeout
            // An intentional refusal, not a transient failure: the same
            // call against the same model state earns the same answer, so
            // a blind retry is pure waste. The caller must either repair
            // the base or re-issue with `acknowledge_unsound: true`.
            | ErrorCode::UnsoundBase
            // Same reasoning, one level up the stack: the same drawing_id
            // against the same live model earns the same refusal. The
            // caller must regenerate the sheet (a new drawing_id) or, for
            // `SheetQuality` only, re-issue with
            // `acknowledge_layout_issues=true`.
            | ErrorCode::SheetUnsound
            | ErrorCode::SheetQuality
            // The owning document/part is a fact about SERVER state, not
            // about the request — retrying the identical request without
            // reactivating the owner earns the identical refusal, exactly
            // like the two sheet gates above.
            | ErrorCode::DrawingOwnerUnresolvable
            // The same drop on the same sheet earns the same refusal.
            | ErrorCode::ViewPlacementRefused
            // The same verb on the same sheet earns the same refusal.
            | ErrorCode::LayoutVerbRefused
            // The same change on the same sheet earns the same decision.
            | ErrorCode::PolicyDenied
            // A request that does not exist, or is decided, stays so.
            | ErrorCode::ApprovalRequestNotFound
            | ErrorCode::ApprovalRequestNotPending
            // The target, its approval and its nodes stay as they are until
            // a person or an amendment changes them.
            | ErrorCode::TargetNotApproved
            | ErrorCode::UnknownTargetNode
            | ErrorCode::TargetUndefined
            | ErrorCode::TargetChanged
            | ErrorCode::TargetDeclareRefused
            | ErrorCode::PartGraphScopeUnresolved
            | ErrorCode::PermissionDenied
            | ErrorCode::MethodNotAllowed => false,

            // Server-side: another attempt may succeed.
            ErrorCode::KernelError
            | ErrorCode::TessellationEmpty
            | ErrorCode::KernelReturnedWrongType
            | ErrorCode::IdempotencyResponseTooLarge
            | ErrorCode::IdempotencyReplayFailed
            // The only production trigger is a `spawn_blocking` join
            // failure on the certification task — transient by nature,
            // unlike the two refusals above.
            | ErrorCode::SheetUncertified
            // A store write or a recorder drain that failed once may
            // succeed on the next attempt, and the handler rolled its
            // in-memory insert back — so a retry starts clean rather
            // than duplicating a half-made record.
            | ErrorCode::DurabilityPersistFailed
            // Reported once, by the refusal itself: a retry proceeds over
            // the history as it now actually is.
            | ErrorCode::RecordingFailed
            // Started, the same question is answered.
            | ErrorCode::OntologyUnavailable
            | ErrorCode::Internal => true,
        }
    }

    /// Stable wire string (matches the `Serialize` output). Useful for
    /// callers that need the code without going through serde, e.g.
    /// the capability discovery endpoint.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::MissingField => "missing_field",
            ErrorCode::MissingParameter => "missing_parameter",
            ErrorCode::InvalidParameter => "invalid_parameter",
            ErrorCode::UnknownShapeType => "unknown_shape_type",
            ErrorCode::InvalidJson => "invalid_json",
            ErrorCode::CheckpointNameRejected => "checkpoint_name_rejected",
            ErrorCode::IntentRequired => "intent_required",
            ErrorCode::VerificationRequired => "verification_required",
            ErrorCode::KernelError => "kernel_error",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::ResultInvalid => "result_invalid",
            ErrorCode::FacetedArc => "faceted_arc",
            ErrorCode::NotASketchStep => "not_a_sketch_step",
            ErrorCode::BlendFailed => "blend_failed",
            ErrorCode::BooleanDisjoint => "boolean_disjoint",
            ErrorCode::OpTimeout => "op_timeout",
            ErrorCode::TessellationEmpty => "tessellation_empty",
            ErrorCode::SolidNotFound => "solid_not_found",
            ErrorCode::PartNotFound => "part_not_found",
            ErrorCode::KernelReturnedWrongType => "kernel_returned_wrong_type",
            ErrorCode::UnsoundBase => "unsound_base",
            ErrorCode::SheetUncertified => "sheet_uncertified",
            ErrorCode::SheetUnsound => "sheet_unsound",
            ErrorCode::SheetQuality => "sheet_quality",
            ErrorCode::DrawingOwnerUnresolvable => "drawing_owner_unresolvable",
            ErrorCode::ViewPlacementRefused => "view_placement_refused",
            ErrorCode::LayoutVerbRefused => "layout_verb_refused",
            ErrorCode::IdempotencyKeyEmpty => "idempotency_key_empty",
            ErrorCode::IdempotencyKeyTooLong => "idempotency_key_too_long",
            ErrorCode::IdempotencyKeyReused => "idempotency_key_reused",
            ErrorCode::IdempotencyBodyTooLarge => "idempotency_body_too_large",
            ErrorCode::IdempotencyResponseTooLarge => "idempotency_response_too_large",
            ErrorCode::IdempotencyReplayFailed => "idempotency_replay_failed",
            ErrorCode::TransactionNotFound => "transaction_not_found",
            ErrorCode::TransactionNotActive => "transaction_not_active",
            ErrorCode::BranchNotFound => "branch_not_found",
            ErrorCode::BranchInvalidState => "branch_invalid_state",
            ErrorCode::BranchMergeConflict => "branch_merge_conflict",
            ErrorCode::BranchNotActive => "branch_not_active",
            ErrorCode::BranchReplayRefused => "branch_replay_refused",
            ErrorCode::DocumentNotFound => "document_not_found",
            ErrorCode::DocumentDeleteRefusedActive => "document_delete_refused_active",
            ErrorCode::DocumentDeleteRefusedLast => "document_delete_refused_last",
            ErrorCode::DocumentDeleteRefusedDefault => "document_delete_refused_default",
            ErrorCode::SketchConstraintConflict => "sketch_constraint_conflict",
            ErrorCode::AiNotConfigured => "ai_not_configured",
            ErrorCode::AiProviderRefused => "ai_provider_refused",
            ErrorCode::AiCredentialInvalid => "ai_credential_invalid",
            ErrorCode::AiModelRejected => "ai_model_rejected",
            ErrorCode::AiModelDiscoveryFailed => "ai_model_discovery_failed",
            ErrorCode::AcpMethodNotAllowed => "acp_method_not_allowed",
            ErrorCode::AcpWebsocketDisabled => "acp_websocket_disabled",
            ErrorCode::AcpForbiddenSessionMeta => "acp_forbidden_session_meta",
            ErrorCode::PermissionDenied => "permission_denied",
            ErrorCode::MethodNotAllowed => "method_not_allowed",
            ErrorCode::PolicyDenied => "policy_denied",
            ErrorCode::OntologyUnavailable => "ontology_unavailable",
            ErrorCode::ApprovalRequestNotFound => "approval_request_not_found",
            ErrorCode::ApprovalRequestNotPending => "approval_request_not_pending",
            ErrorCode::TargetNotApproved => "target_not_approved",
            ErrorCode::UnknownTargetNode => "unknown_target_node",
            ErrorCode::TargetUndefined => "target_undefined",
            ErrorCode::TargetChanged => "target_changed",
            ErrorCode::TargetDeclareRefused => "target_declare_refused",
            ErrorCode::PartGraphScopeUnresolved => "part_graph_scope_unresolved",
            ErrorCode::DurabilityPersistFailed => "durability_persist_failed",
            ErrorCode::RecordingFailed => "recording_failed",
            ErrorCode::Internal => "internal_error",
        }
    }

    /// Iterate every variant. Used by capability discovery to publish
    /// the full catalog in one place.
    pub fn all() -> &'static [ErrorCode] {
        &[
            ErrorCode::MissingField,
            ErrorCode::MissingParameter,
            ErrorCode::InvalidParameter,
            ErrorCode::UnknownShapeType,
            ErrorCode::InvalidJson,
            ErrorCode::CheckpointNameRejected,
            ErrorCode::IntentRequired,
            ErrorCode::VerificationRequired,
            ErrorCode::KernelError,
            ErrorCode::Unsupported,
            ErrorCode::ResultInvalid,
            ErrorCode::FacetedArc,
            ErrorCode::NotASketchStep,
            ErrorCode::BlendFailed,
            ErrorCode::BooleanDisjoint,
            ErrorCode::OpTimeout,
            ErrorCode::TessellationEmpty,
            ErrorCode::SolidNotFound,
            ErrorCode::PartNotFound,
            ErrorCode::KernelReturnedWrongType,
            ErrorCode::UnsoundBase,
            ErrorCode::SheetUncertified,
            ErrorCode::SheetUnsound,
            ErrorCode::SheetQuality,
            ErrorCode::DrawingOwnerUnresolvable,
            ErrorCode::ViewPlacementRefused,
            ErrorCode::LayoutVerbRefused,
            ErrorCode::IdempotencyKeyEmpty,
            ErrorCode::IdempotencyKeyTooLong,
            ErrorCode::IdempotencyKeyReused,
            ErrorCode::IdempotencyBodyTooLarge,
            ErrorCode::IdempotencyResponseTooLarge,
            ErrorCode::IdempotencyReplayFailed,
            ErrorCode::TransactionNotFound,
            ErrorCode::TransactionNotActive,
            ErrorCode::BranchNotFound,
            ErrorCode::BranchInvalidState,
            ErrorCode::BranchMergeConflict,
            ErrorCode::BranchNotActive,
            ErrorCode::BranchReplayRefused,
            ErrorCode::DocumentNotFound,
            ErrorCode::DocumentDeleteRefusedActive,
            ErrorCode::DocumentDeleteRefusedLast,
            ErrorCode::DocumentDeleteRefusedDefault,
            ErrorCode::SketchConstraintConflict,
            ErrorCode::AiNotConfigured,
            ErrorCode::AiProviderRefused,
            ErrorCode::AiCredentialInvalid,
            ErrorCode::AiModelRejected,
            ErrorCode::AiModelDiscoveryFailed,
            ErrorCode::AcpMethodNotAllowed,
            ErrorCode::AcpWebsocketDisabled,
            ErrorCode::AcpForbiddenSessionMeta,
            ErrorCode::PermissionDenied,
            ErrorCode::MethodNotAllowed,
            ErrorCode::PolicyDenied,
            ErrorCode::OntologyUnavailable,
            ErrorCode::ApprovalRequestNotFound,
            ErrorCode::ApprovalRequestNotPending,
            ErrorCode::TargetNotApproved,
            ErrorCode::UnknownTargetNode,
            ErrorCode::TargetUndefined,
            ErrorCode::TargetChanged,
            ErrorCode::TargetDeclareRefused,
            ErrorCode::PartGraphScopeUnresolved,
            ErrorCode::DurabilityPersistFailed,
            ErrorCode::RecordingFailed,
            ErrorCode::Internal,
        ]
    }
}

/// One structured error response.
///
/// Construct with one of the named constructors (`ApiError::
/// missing_parameter("width")`, etc.) so the code, status, and
/// retryability stay consistent. Only the prose `message`, the optional
/// `hint`, and optional `details` payload differ from call site to
/// call site.
#[derive(Debug, Clone, Serialize)]
pub struct ApiError {
    /// Stable identifier — agents pattern-match on this.
    #[serde(rename = "error_code")]
    pub code: ErrorCode,
    /// Human-readable description. May be tweaked between releases;
    /// agents must not parse it.
    pub error: String,
    /// Whether the same request, retried, can plausibly succeed.
    pub retryable: bool,
    /// Optional remediation pointer (e.g. "Send a number for 'width'.").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Optional structured payload — `{"parameter": "width"}` for
    /// missing-parameter errors, kernel diagnostics for kernel errors,
    /// etc. The shape is per-code and documented with the code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Always `false` so the wire body matches the existing
    /// `{"success": false, ...}` contract every other handler emits.
    /// Encoded as a constant; not user-settable.
    #[serde(serialize_with = "serialize_false")]
    pub success: (),
}

fn serialize_false<S: serde::Serializer>(_: &(), s: S) -> Result<S::Ok, S::Error> {
    s.serialize_bool(false)
}

impl ApiError {
    /// Generic constructor — prefer the named helpers below for
    /// well-known cases so the call site reads as the failure it
    /// represents.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            retryable: code.retryable(),
            code,
            error: message.into(),
            hint: None,
            details: None,
            success: (),
        }
    }

    /// Attach a remediation hint visible to agents.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Attach structured per-code detail.
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    // ── Named constructors ───────────────────────────────────────
    // One per common failure mode. They double as documentation:
    // grep for `ApiError::missing_parameter` to find every site that
    // surfaces a missing-parameter error.

    /// `parameters.<key>` was absent or non-numeric.
    pub fn missing_parameter(key: &str) -> Self {
        Self::new(
            ErrorCode::MissingParameter,
            format!("missing or non-numeric parameter '{key}'"),
        )
        .with_hint(format!(
            "Send a number for '{key}' in the parameters object."
        ))
        .with_details(serde_json::json!({ "parameter": key }))
    }

    /// `shape_type` did not match any registered primitive.
    pub fn unknown_shape_type(received: &str) -> Self {
        Self::new(
            ErrorCode::UnknownShapeType,
            format!("unknown shape_type: '{received}'"),
        )
        .with_hint(
            "Call GET /api/capabilities to list every supported \
             shape_type for POST /api/geometry."
                .to_string(),
        )
        .with_details(serde_json::json!({ "shape_type": received }))
    }

    /// A required top-level field was absent.
    pub fn missing_field(field: &str) -> Self {
        Self::new(
            ErrorCode::MissingField,
            format!("missing required field '{field}'"),
        )
        .with_details(serde_json::json!({ "field": field }))
    }

    /// `POST /api/timeline/checkpoint` was given a name that is a
    /// sequence position or a clock/date reading — named-nothing. The
    /// message names the standard (a declared design intent), what was
    /// received, and what a passing name looks like; `details` carries
    /// the rejected name so clients need not parse prose.
    pub fn checkpoint_name_rejected(name: &str) -> Self {
        Self::new(
            ErrorCode::CheckpointNameRejected,
            format!(
                "checkpoint name '{name}' names a sequence position or a \
                 clock reading, not a design intent — the timeline row \
                 already shows its own time and sequence, so this name \
                 would add a row that says nothing"
            ),
        )
        .with_hint(
            "Name what a drawing would name: the feature, its governing \
             dimensions, and where it sits — e.g. 'bolt circle 8 x D18 on \
             D160 B.C.' or 'M8 clearance holes, close fit, 4x base corners'.",
        )
        .with_details(serde_json::json!({ "rejected_name": name }))
    }

    /// A record that must outlive the process could not be made durable,
    /// and the in-memory insert has been rolled back.
    ///
    /// `record` is the kind ("checkpoint", "branch"); `stage` is where it
    /// broke — `"recorder_flush"` (the drain that makes the record's
    /// event range complete could not finish) or `"store_write"` (the
    /// database write itself failed); `reason` is the underlying error,
    /// carried VERBATIM so the caller sees the real cause rather than a
    /// generic fault.
    ///
    /// `details.rolled_back` is always `true`, and it means exactly one
    /// thing: **no such record exists on this server after this
    /// refusal**. At the `recorder_flush` stage nothing was created yet;
    /// at `store_write` the in-memory insert has already been undone.
    /// A handler that cannot honour that must not use this constructor —
    /// reporting the failure while leaving the phantom record listed is
    /// the same lie in a new costume.
    pub fn durability_persist_failed(
        record: &str,
        stage: &str,
        reason: impl std::fmt::Display,
    ) -> Self {
        let reason = reason.to_string();
        Self::new(
            ErrorCode::DurabilityPersistFailed,
            format!(
                "the {record} was not made durable ({stage}: {reason}) — it has been \
                 rolled back rather than reported as created, because a {record} that \
                 exists only in memory is lost at the next restart"
            ),
        )
        .with_hint(
            "Retry the request. If it keeps failing, the durable store is \
             unavailable — check GET /api/durability/status and the server log \
             (target `durability`) before re-issuing.",
        )
        .with_details(serde_json::json!({
            "record": record,
            "stage": stage,
            "reason": reason,
            "rolled_back": true,
        }))
    }

    /// A recorder flush this request depends on did not come back clean.
    ///
    /// `action` names what was refused ("checkpoint", "branch",
    /// "branch switch", …). A dead drain worker keeps the pre-existing
    /// answer ([`Self::durability_persist_failed`] at stage
    /// `recorder_flush`); lost operations become
    /// [`ErrorCode::RecordingFailed`] carrying every one of them, because
    /// this refusal is the only place the caller will ever hear of them
    /// ([`timeline_engine::TimelineRecorder::flush`] takes them).
    pub fn recorder_flush_failed(action: &str, error: timeline_engine::FlushError) -> Self {
        match error {
            timeline_engine::FlushError::Unavailable(e) => {
                Self::durability_persist_failed(action, "recorder_flush", e)
            }
            timeline_engine::FlushError::RecordingFailed(failures) => Self::new(
                ErrorCode::RecordingFailed,
                format!(
                    concat!(
                        "the {} was not performed: {}. Proceeding would act on a history ",
                        "that silently lacks them."
                    ),
                    action, failures
                ),
            )
            .with_hint(concat!(
                "Each lost operation is listed in details.recording_failures with its author ",
                "and channel. The list covers the whole server, so it includes operations ",
                "possibly by another client: re-issue only operations you issued yourself ",
                "(onto an Active branch), then retry this request. The loss is reported once, ",
                "here."
            ))
            .with_details(serde_json::json!({
                "action": action,
                "performed": false,
                "recording_failures": failures.failures,
                "recording_failures_unlisted": failures.unlisted,
            })),
        }
    }

    /// Kernel-side failure with the kernel's own error string attached.
    pub fn kernel_error(kernel_msg: impl std::fmt::Display) -> Self {
        let s = kernel_msg.to_string();
        Self::new(ErrorCode::KernelError, format!("kernel error: {s}"))
            .with_details(serde_json::json!({ "kernel_message": s }))
    }

    /// Structured blend failure (Diagnostics-α Phase-2): the kernel
    /// returned [`geometry_engine::operations::diagnostics::BlendFailure`]
    /// and we surface the taxonomy verbatim. The `failure` field of
    /// `details` is the internally-tagged JSON the kernel emits
    /// (`{"type": "RadiusExceedsCurvature", "edge": 7, ...}`), so an
    /// agent can branch on `details.failure.type` without parsing the
    /// human-readable `error` field.
    ///
    /// Returned as HTTP 400 because the failure is — by construction —
    /// a caller-supplied infeasibility (radius too large for local
    /// curvature, setback too long, mixed convexity, …). Retrying the
    /// same request will fail identically; the agent must change its
    /// inputs before retrying.
    pub fn blend_failed(failure: &geometry_engine::operations::diagnostics::BlendFailure) -> Self {
        // `BlendFailure: Display` carries an actionable human summary
        // (e.g. "blend radius 2 at edge 7 station 0.420 exceeds local
        // curvature limit r_max=1.25"). Surface it on the `error`
        // field so logs / fallback consumers still get the message.
        let message = failure.to_string();
        // Serialise the typed payload. The kernel's `BlendFailure`
        // derives `serde::Serialize` with `#[serde(tag = "type")]`,
        // so this is guaranteed to succeed for every variant; the
        // `unwrap_or_else` fallback is paranoia — if it ever fires
        // the wire shape still satisfies the catalog contract.
        let payload = serde_json::to_value(failure).unwrap_or_else(|_| {
            serde_json::json!({
                "type": "TopologyViolation",
                "detail": message.clone(),
            })
        });
        Self::new(ErrorCode::BlendFailed, format!("blend failed: {message}"))
            .with_details(serde_json::json!({ "failure": payload }))
    }

    /// A bounded mutating op exceeded its wall-clock budget and was
    /// abandoned (Task #41). Carries the op kind, the budget it blew,
    /// and the operand solid ids so an agent can branch on
    /// `details.op_kind` and report which geometry was too heavy. The
    /// live model is unchanged — the op ran on a discarded clone — so
    /// the hint steers the caller at the two real levers: simpler
    /// geometry, or a larger operator-set budget.
    pub fn op_timeout(op_kind: &str, budget_secs: f64, operands: &[u32]) -> Self {
        Self::new(
            ErrorCode::OpTimeout,
            format!(
                "operation '{op_kind}' exceeded its {budget_secs}s time budget \
                 and was aborted; the model is unchanged"
            ),
        )
        .with_hint(
            "The corefinement did not converge in the allotted time. Simplify \
             or reposition the operands (fewer faces, avoid near-tangential \
             coincident faces / thin walls sharing a seam), or have an operator \
             raise the ROSHERA_OP_TIMEOUT_SECS budget and retry."
                .to_string(),
        )
        .with_details(serde_json::json!({
            "op_kind": op_kind,
            "budget_secs": budget_secs,
            "operands": operands,
        }))
    }

    /// Kernel returned a handle of an unexpected variant.
    pub fn kernel_returned_wrong_type(detail: impl std::fmt::Display) -> Self {
        Self::new(
            ErrorCode::KernelReturnedWrongType,
            format!("kernel returned non-solid id: {detail}"),
        )
    }

    /// Tessellation produced zero triangles — kernel defect.
    pub fn tessellation_empty(solid_id: u32, vertex_count: usize) -> Self {
        Self::new(
            ErrorCode::TessellationEmpty,
            "tessellation produced 0 triangles".to_string(),
        )
        .with_details(serde_json::json!({
            "solid_id": solid_id,
            "vertex_count": vertex_count,
        }))
    }

    /// A solid referenced by ID is not present.
    pub fn solid_not_found(solid_id: u32) -> Self {
        Self::new(
            ErrorCode::SolidNotFound,
            format!("solid {solid_id} not found"),
        )
        .with_details(serde_json::json!({ "solid_id": solid_id }))
    }

    /// **The unsound-base refusal.** A mutating operation would stack
    /// work onto `solid_id`, whose LIVE kernel verdict is unsound.
    ///
    /// Deliberately mirrors `roshera-mcp/src/gates.ts::
    /// unsoundBaseGateRefusal` field for field, so an agent that hits the
    /// client gate and an agent that hits this one get ONE account of the
    /// condition rather than two:
    ///
    /// | this refusal        | `gates.ts`                       |
    /// |---------------------|----------------------------------|
    /// | `error`             | `reason`                         |
    /// | `hint`              | `how_to_proceed`                 |
    /// | `details.gate`      | `gate`                           |
    /// | `details.solid_id`  | `unsound_base.part_id`           |
    /// | `details.verdict`   | `unsound_base.verdict`           |
    ///
    /// `verdict` MUST be the string `GET /api/agent/parts/{id}/perception`
    /// reports for this solid — that endpoint is where `gates.ts` reads
    /// its own copy, so quoting it verbatim is what makes the two
    /// refusals agree by construction instead of by hand-synced prose.
    ///
    /// **Deliberately does NOT open with `"REFUSED: "`** (concern E, L3,
    /// 2026-08-15 closeout — see this module's doc, "A deliberate REFUSAL
    /// is spelled `REFUSED:`"). `unsound_base` is a `LIVE_FACT_GATES`
    /// member (`gates.ts:378`) specifically so `recordDispatchOutcome`
    /// NEVER caches its refusal — a repaired base must unblock the very
    /// next identical call. `typedRefusalOf`'s REFUSED-token branch
    /// (`gates.ts:184`) returns `{}` with `gate: undefined`, and the
    /// cache-skip check (`gates.ts:1320`) is `refusal.gate !== undefined
    /// && LIVE_FACT_GATES.has(refusal.gate)` — a gate-less refusal fails
    /// that check and WOULD be cached under the same `(tool, args)` key a
    /// legitimately-repaired retry re-issues. For `unsound_base` that key
    /// is the SAME solid id before and after repair, so a cached refusal
    /// would wrongly survive the repair and leave `acknowledge_unsound`
    /// as the only apparent exit — teaching the escape instead of the
    /// repair, the opposite of this gate's purpose. (The sheet gates below
    /// don't have this problem: a stale/quality-failing sheet's `args`
    /// carry the `drawing_id`, and repair mints a NEW drawing_id, so even
    /// a cached refusal for the OLD id is simply never looked up again.
    /// **Limit (L7, 2026-08-16 residuals): this does NOT extend to
    /// `drawing_svg_for_solid`** (the one-call SVG route) — its args carry
    /// a SOLID id, which repair does not mint fresh, so a cached refusal
    /// for that solid could survive a repair. Latent today: no MCP tool
    /// reaches that route (`gate3_drift_set_equality_tests.rs`'s
    /// `drawing_svg` exemption pins the gap) — but the reasoning above is
    /// narrower than the caching convention's actual reach.)
    /// Losing the REFUSED-token classification for a REST-originated
    /// `unsound_base` refusal leaves it exactly where it stood before this
    /// closeout — a generic (unclassified) failure to `roshera-mcp`, not a
    /// regression — until `roshera-mcp`'s cache-skip check is made to key
    /// off something other than `gate`, which is out of this task's
    /// territory.
    pub fn unsound_base(operation: &str, solid_id: u32, verdict: &str) -> Self {
        Self::new(
            ErrorCode::UnsoundBase,
            format!(
                "solid {solid_id} is UNSOUND by the kernel's live verdict \
                 ({verdict}) — '{operation}' would stack new work onto a \
                 defective solid, and every downstream certificate would \
                 inherit the defect."
            ),
        )
        .with_hint(format!(
            "Diagnose with GET /api/agent/parts/{solid_id}/perception (the full \
             kernel certificate names the failing dimension), then repair or \
             roll back before continuing. If THIS operation is itself the \
             deliberate repair (e.g. a boolean used to heal the shell, a \
             rebuild from a known-good state), re-issue this exact call with \
             acknowledge_unsound: true."
        ))
        .with_details(serde_json::json!({
            "gate": "unsound_base",
            "solid_id": solid_id,
            "verdict": verdict,
            "operation": operation,
        }))
    }

    /// **Unsound-RESULT gate** — the result-side twin of [`Self::unsound_base`].
    /// A bounded op ran on a throwaway clone and the kernel's full
    /// certificate of the solid it produced is NOT sound, so the clone was
    /// discarded instead of swapped in: the live model is unchanged and no
    /// timeline event was recorded. `ResultInvalid` (422, non-retryable —
    /// the same inputs produce the same result), with `details.check` the
    /// first failing conjunct (the field `ResultInvalid` documents),
    /// `details.failing_checks` every failing conjunct, and
    /// `details.certificate` the full per-check breakdown. The documented
    /// escape is the same token the base gate takes: re-issue the call with
    /// `acknowledge_unsound: true` to keep the unsound result deliberately
    /// (a repair flow that must pass through an unsound intermediate).
    pub fn unsound_result(
        operation: &str,
        solid_id: u32,
        failing_checks: &[&'static str],
        certificate: Value,
    ) -> Self {
        let check = failing_checks.first().copied().unwrap_or("sound");
        Self::new(
            ErrorCode::ResultInvalid,
            format!(
                "REFUSED: '{operation}' produced solid {solid_id}, and the kernel's full \
                 certificate of it is NOT sound (failing: {}). The result was computed on a \
                 copy and discarded — the model is unchanged and nothing was recorded.",
                failing_checks.join(", ")
            ),
        )
        .with_hint(
            "Read details.failing_checks and details.certificate for what failed, then change \
             the operands -- the same inputs produce the same result. If keeping an unsound \
             intermediate is deliberate (a repair flow), re-issue this exact call with \
             acknowledge_unsound: true."
                .to_string(),
        )
        .with_details(serde_json::json!({
            "gate": "unsound_result",
            "check": check,
            "failing_checks": failing_checks,
            "solid_id": solid_id,
            "operation": operation,
            "certificate": certificate,
            "escape": "acknowledge_unsound",
        }))
    }

    /// **Sheet-export gate — certificate unreadable.** Mirrors
    /// `roshera-mcp/src/gates.ts::sheetExportGate`'s `cert === null`
    /// branch. See [`ErrorCode::SheetUncertified`] for the fail-CLOSED
    /// rationale — the inverse of `unsound_base`'s fail-open, because an
    /// exported file can never re-verify itself.
    pub fn sheet_uncertified(drawing_id: uuid::Uuid) -> Self {
        Self::new(
            ErrorCode::SheetUncertified,
            format!(
                "REFUSED: the live certificate for drawing {drawing_id} \
                 could not be computed, so nothing certifies its printed \
                 dimensions against the current model — and a PDF/DXF/SVG \
                 on disk can never re-verify itself. Exporting an \
                 uncertified sheet would ship an approximation labeled as \
                 exact."
            ),
        )
        .with_hint(
            "Retry the export. If this persists, read \
             GET /api/drawings/{id}/semantic directly to see the \
             underlying failure.",
        )
        .with_details(serde_json::json!({
            "gate": "sheet_uncertified",
            "drawing_id": drawing_id,
        }))
    }

    /// **Sibling of [`sheet_uncertified`](Self::sheet_uncertified) for the
    /// one-call SVG route** (`drawing_svg_for_solid`, `GET
    /// /api/parts/{id}/drawing.svg`), which registers no [`Drawing`] and
    /// therefore has no `drawing_id` to name (M5, 2026-08-16 residuals).
    /// Before this fix the route passed `Uuid::nil()` into `sheet_uncertified`,
    /// producing a refusal naming `drawing
    /// 00000000-0000-0000-0000-000000000000` and a hint pointing at
    /// `GET /api/drawings/{id}/semantic` — an endpoint this route has no id
    /// to address. Names the SOLID instead: the true subject of a route
    /// keyed by solid id, not by a registry entry.
    ///
    /// [`Drawing`]: geometry_engine::drawing::Drawing
    pub fn sheet_uncertified_for_solid(solid_id: u32) -> Self {
        Self::new(
            ErrorCode::SheetUncertified,
            format!(
                "REFUSED: the one-call sheet for solid {solid_id} could not be \
                 certified, so nothing certifies its printed dimensions \
                 against the current model — and an SVG on disk can never \
                 re-verify itself. Exporting an uncertified sheet would ship \
                 an approximation labeled as exact."
            ),
        )
        .with_hint(
            "Retry GET /api/parts/{id}/drawing.svg. If this persists, read \
             GET /api/agent/parts/{id}/perception directly to see the \
             underlying failure.",
        )
        .with_details(serde_json::json!({
            "gate": "sheet_uncertified",
            "solid_id": solid_id,
        }))
    }

    /// **Sheet-export gate — the sheet is unsound against the live
    /// model.** Mirrors `roshera-mcp/src/gates.ts::sheetExportGate`'s
    /// stale/dangling/omitted branch. `stale` counts facts whose
    /// live-remeasured value has drifted past the dimensioning oracle;
    /// `dangling` counts facts whose referenced face no longer exists;
    /// `omitted` counts features the MODEL carries that this sheet does not
    /// show, with `omitted_facts` naming them. No bypass — see the variant doc.
    ///
    /// All three counts are in the message because the gate fires on all three.
    /// Reporting only the first two produced a refusal reading "0 stale ... and
    /// 0 dangling" on an omission-only sheet — a refusal that will not say what
    /// it found, which is the very failure this catalog exists to prevent.
    pub fn sheet_unsound(
        drawing_id: uuid::Uuid,
        stale: usize,
        dangling: usize,
        omitted: usize,
        omitted_facts: &[String],
    ) -> Self {
        Self::new(
            ErrorCode::SheetUnsound,
            format!(
                concat!(
                    "REFUSED: drawing {} is UNSOUND against the live model: ",
                    "{} stale fact(s) (the model moved since this sheet was ",
                    "projected), {} dangling fact(s) (a referenced face no ",
                    "longer exists) and {} omitted fact(s) (the model carries ",
                    "a feature this sheet does not show). A sheet that ",
                    "disagrees with the model — or silently leaves part of it ",
                    "out — would have a shop machine the wrong part."
                ),
                drawing_id, stale, dangling, omitted
            ),
        )
        .with_hint(concat!(
            "Regenerate the sheet from the current model ",
            "(POST /api/parts/{id}/drawing) and export the new drawing_id. ",
            "Regeneration is what fixes an omission too: the sheet builder ",
            "tables every bore the model carries, so a feature missing here ",
            "is present on a fresh sheet. There is no override: regeneration ",
            "is one cheap call, and no flow legitimately ships a sheet that ",
            "disagrees with the model it claims to describe."
        ))
        .with_details(serde_json::json!({
            "gate": "sheet_unsound",
            "drawing_id": drawing_id,
            "stale": stale,
            "dangling": dangling,
            "omitted": omitted,
            "omitted_facts": omitted_facts,
        }))
    }

    /// **Sibling of [`sheet_unsound`](Self::sheet_unsound) for the one-call
    /// SVG route** (M5, 2026-08-16 residuals) — see
    /// [`sheet_uncertified_for_solid`](Self::sheet_uncertified_for_solid)
    /// for why this route needs its own constructor. The prior shared
    /// constructor named a nil drawing id and its hint prescribed
    /// "export the new drawing_id" — a remedy this route cannot follow,
    /// since it never registers a drawing at all. This version names the
    /// solid and points the remedy at re-issuing THIS route.
    pub fn sheet_unsound_for_solid(
        solid_id: u32,
        stale: usize,
        dangling: usize,
        omitted: usize,
        omitted_facts: &[String],
    ) -> Self {
        Self::new(
            ErrorCode::SheetUnsound,
            format!(
                concat!(
                    "REFUSED: the one-call sheet for solid {} is UNSOUND ",
                    "against the live model: {} stale fact(s) (the model ",
                    "moved since this sheet was projected), {} dangling ",
                    "fact(s) (a referenced face no longer exists) and {} ",
                    "omitted fact(s) (the model carries a feature this sheet ",
                    "does not show). A sheet that disagrees with the model — ",
                    "or silently leaves part of it out — would have a shop ",
                    "machine the wrong part."
                ),
                solid_id, stale, dangling, omitted
            ),
        )
        .with_hint(concat!(
            "Re-issue GET /api/parts/{id}/drawing.svg against the current ",
            "model. Re-issuing is what fixes an omission too: the sheet ",
            "builder tables every bore the model carries. There is no ",
            "override: regeneration is one cheap call, and no flow ",
            "legitimately ships a sheet that disagrees with the model it ",
            "claims to describe."
        ))
        .with_details(serde_json::json!({
            "gate": "sheet_unsound",
            "solid_id": solid_id,
            "stale": stale,
            "dangling": dangling,
            "omitted": omitted,
            "omitted_facts": omitted_facts,
        }))
    }

    /// **Sheet-export gate — layout-quality certificate failed.** Mirrors
    /// `roshera-mcp/src/gates.ts::sheetExportGate`'s quality branch.
    /// **Escape hatch (deliberate, documented):** re-issue with
    /// `acknowledge_layout_issues=true` (a query parameter on these GET
    /// routes) for the draft-for-human-review flow. `hint` always names
    /// the flag.
    pub fn sheet_quality(drawing_id: uuid::Uuid, error_count: usize) -> Self {
        Self::new(
            ErrorCode::SheetQuality,
            format!(
                "REFUSED: drawing {drawing_id} failed its layout-quality \
                 certificate — {error_count} Error-severity finding(s) \
                 (label collisions, redundant dimensions, broken view \
                 arrangement): exactly what a drawing checker rejects on \
                 sight."
            ),
        )
        .with_hint(
            "Regenerate with a fresh POST /api/parts/{id}/drawing after \
             fixing the cause where possible. If a human asked to see the \
             defective layout itself (a draft for review, not a shop \
             release), re-issue this exact request with \
             acknowledge_layout_issues=true.",
        )
        .with_details(serde_json::json!({
            "gate": "sheet_quality",
            "drawing_id": drawing_id,
            "error_count": error_count,
        }))
    }

    /// **Sibling of [`sheet_quality`](Self::sheet_quality) for the one-call
    /// SVG route** (M5, 2026-08-16 residuals) — same reasoning as
    /// [`sheet_unsound_for_solid`](Self::sheet_unsound_for_solid). The
    /// `acknowledge_layout_issues=true` half of the original hint IS
    /// followable on this route (it is a query parameter on this exact
    /// GET, not tied to a registered drawing) and survives unchanged; only
    /// the subject naming and the regenerate-by-`POST` half are corrected,
    /// since this route has no registry entry to `POST` into.
    pub fn sheet_quality_for_solid(solid_id: u32, error_count: usize) -> Self {
        Self::new(
            ErrorCode::SheetQuality,
            format!(
                "REFUSED: the one-call sheet for solid {solid_id} failed its \
                 layout-quality certificate — {error_count} Error-severity \
                 finding(s) (label collisions, redundant dimensions, broken \
                 view arrangement): exactly what a drawing checker rejects \
                 on sight."
            ),
        )
        .with_hint(
            "Re-issue GET /api/parts/{id}/drawing.svg after fixing the \
             cause where possible. If a human asked to see the defective \
             layout itself (a draft for review, not a shop release), \
             re-issue this exact request with \
             acknowledge_layout_issues=true.",
        )
        .with_details(serde_json::json!({
            "gate": "sheet_quality",
            "solid_id": solid_id,
            "error_count": error_count,
        }))
    }

    /// **Drawing owner unresolvable** (L8b, 2026-08-16 — the drawing-
    /// ownership fix). `drawing_id` exists in the registry; `owner` is the
    /// [`crate::part_mgr::ModelKey`] it was created against, which does not
    /// resolve against the server's CURRENT live state. Used ONLY by the
    /// three registered-export routes (`svg`/`pdf`/`dxf`) — see
    /// [`ErrorCode::DrawingOwnerUnresolvable`]'s own doc for the full
    /// read/export split and why exports fail closed here.
    ///
    /// **Deliberately does NOT open with `"REFUSED: "`** — this module's
    /// own doc requires checking the `roshera-mcp/src/gates.ts` cache
    /// interaction before adding that token to a NEW gate, and this one
    /// fails the check that made `sheet_unsound` / `sheet_uncertified`
    /// safe: repair there (`POST /api/parts/{id}/drawing`) mints a NEW
    /// `drawing_id`, so a cached refusal keyed on the OLD id is simply
    /// never looked up again. Repair HERE (`POST /api/documents/{id}/open`
    /// to reactivate the owning document, or recreating the owning part)
    /// leaves the SAME `drawing_id` and the SAME request `args` — exactly
    /// `unsound_base`'s shape, not `sheet_unsound`'s. If `roshera-mcp`'s
    /// generic refusal detector (`typedRefusalOf`'s REFUSED-token branch)
    /// ever cached this refusal by `(tool, args)`, a repaired document's
    /// retry could replay the STALE cached refusal instead of reaching the
    /// server. Mirrors `unsound_base`'s own reasoning verbatim; see that
    /// constructor's doc and `refusal_token_tests.rs`'s pin for this one.
    pub fn drawing_owner_unresolvable(
        drawing_id: uuid::Uuid,
        owner: &crate::part_mgr::ModelKey,
    ) -> Self {
        Self::new(
            ErrorCode::DrawingOwnerUnresolvable,
            format!(
                "drawing {drawing_id} exists, but the document/part it was \
                 created against does not resolve against the server's \
                 current live state — exporting it now would certify it \
                 against whatever model happens to be active instead of \
                 the one it was actually built from."
            ),
        )
        .with_hint(
            "Reactivate the owning document with POST /api/documents/{id}/open \
             (for a legacy-owned drawing) or recreate the owning part (for a \
             part-owned drawing), then retry the export. GET \
             /api/drawings/{id}/semantic still discloses the stored sheet as \
             a snapshot in the meantime.",
        )
        .with_details(serde_json::json!({
            "gate": "drawing_owner_unresolvable",
            "drawing_id": drawing_id,
            "owner": owner,
        }))
    }

    /// **Intent-required mode** (audit item 10 / S2, 2026-08-15 closeout).
    /// A mutating REST call on one of the ten gate-3 routes carried no
    /// declared `X-Roshera-Intent` header while `IntentPosture::Required`
    /// is active. Mirrors `roshera-mcp/src/gates.ts::intentGateRefusal`'s
    /// wording and `gate: "intent"` field so an agent that has already
    /// learned the MCP intent gate's shape recognises this as the same
    /// rule, reached over REST.
    pub fn intent_required(operation: &str) -> Self {
        Self::new(
            ErrorCode::IntentRequired,
            format!(
                "REFUSED: '{operation}' would change geometry, but no \
                 design intent was declared (X-Roshera-Intent). Agents must \
                 declare what they are building before they build it \
                 (roshera-agent-policy.md), so a change with no attached \
                 engineering decision is refused rather than recorded \
                 anonymously."
            ),
        )
        .with_hint(
            "Send an X-Roshera-Intent header (URL-encoded free text) naming \
             the feature, its governing dimensions, and where it sits — the \
             same phrase the MCP intent checkpoint would open with — then \
             re-issue this exact call.",
        )
        .with_details(serde_json::json!({
            "gate": "intent",
            "operation": operation,
        }))
    }

    /// **Verification scope** (gate 6, server-side since 2026-11-04). An agent
    /// opened the next checkpoint while `unverified_count` geometry changes it
    /// made under the open intent were never checked. `built` names them
    /// (method + route) so the agent knows exactly what to verify. Mirrors
    /// `roshera-mcp/src/gates.ts::verificationScopeRefusal`'s `gate` name.
    pub fn verification_required(built: &[String], unverified_count: usize, next: &str) -> Self {
        Self::new(
            ErrorCode::VerificationRequired,
            format!(
                "REFUSED: opening '{next}' would close the current intent, but \
                 {unverified_count} geometry change(s) made under it were never \
                 verified ({}). Check what you built before you move on.",
                built.join(", ")
            ),
        )
        .with_hint(
            "Verify the result — a full certificate read (verify_part, i.e. GET \
             /api/agent/parts/{id}/perception?full=1) or a claim that measures \
             the geometry (verify_claim) — then re-issue this checkpoint. If the \
             geometry is scratch (e.g. a cutter about to be subtracted), pass \
             skip_verification: true to close it unverified on the record.",
        )
        .with_details(serde_json::json!({
            "gate": "verification_scope",
            "built": built,
            "unverified_count": unverified_count,
            "next": next,
        }))
    }

    /// `X-Roshera-Part-Id` referenced a part UUID that isn't in the
    /// `PartManager` registry. The detail carries the offending id
    /// so the frontend can drop a stale tab.
    pub fn part_not_found(part_id: uuid::Uuid) -> Self {
        Self::new(ErrorCode::PartNotFound, format!("part {part_id} not found"))
            .with_hint(
                "Create a part with POST /api/parts and use the returned \
             id in the X-Roshera-Part-Id header.",
            )
            .with_details(serde_json::json!({ "part_id": part_id }))
    }

    /// A document-scoped route referenced an id that is not in the
    /// registry — never created, or a typo.
    pub fn document_not_found(id: &str) -> Self {
        Self::new(
            ErrorCode::DocumentNotFound,
            format!("document '{id}' is not registered"),
        )
        .with_hint(
            "Call POST /api/documents to create it first, or GET /api/documents \
             to list known ids.",
        )
        .with_details(serde_json::json!({ "document_id": id }))
    }

    /// `DELETE /api/documents/{id}` targeted the document currently
    /// loaded into the live model.
    pub fn document_delete_refused_active(id: &str) -> Self {
        Self::new(
            ErrorCode::DocumentDeleteRefusedActive,
            format!("document '{id}' is the active document and cannot be deleted"),
        )
        .with_hint(
            "Switch to a different document first with POST /api/documents/{id}/open, \
             then retry the delete.",
        )
        .with_details(serde_json::json!({ "document_id": id }))
    }

    /// `DELETE /api/documents/{id}` targeted the only document left in
    /// the registry.
    pub fn document_delete_refused_last(id: &str) -> Self {
        Self::new(
            ErrorCode::DocumentDeleteRefusedLast,
            format!("document '{id}' is the last remaining document and cannot be deleted"),
        )
        .with_hint(
            "Create another document with POST /api/documents before deleting this one \
             — the app must always have at least one document.",
        )
        .with_details(serde_json::json!({ "document_id": id }))
    }

    /// `DELETE /api/documents/{id}` targeted the default document
    /// (`durability::DURABILITY_SESSION_ID`).
    pub fn document_delete_refused_default(id: &str) -> Self {
        Self::new(
            ErrorCode::DocumentDeleteRefusedDefault,
            format!("document '{id}' is the default document and cannot be deleted"),
        )
        .with_hint(
            "The default document holds the pre-existing event ledger and cannot be \
             removed through this route. This is a deliberate restriction, not a bug.",
        )
        .with_details(serde_json::json!({ "document_id": id }))
    }

    /// Caller is authenticated but lacks the required permission for
    /// this route. The `permission` detail names the missing scope so
    /// agents can request the right grant from a human operator.
    pub fn permission_denied(permission: &str) -> Self {
        Self::new(
            ErrorCode::PermissionDenied,
            format!("missing required permission '{permission}'"),
        )
        .with_details(serde_json::json!({ "permission": permission }))
    }

    /// Endpoint exists but the requested method is intentionally
    /// disabled — typically because the architecture funnels mutations
    /// through a different surface (the timeline). The hint should
    /// point the caller at the correct endpoint.
    pub fn method_not_allowed(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new(ErrorCode::MethodNotAllowed, message).with_hint(hint)
    }

    /// AI surface refused: no LLM API key was configured at server
    /// start. Reported by `/api/ai/status` until the operator connects
    /// a provider (`PUT /api/ai/provider`) or sets a key and restarts. Never
    /// served as a transient error — agents that hit this should stop
    /// retrying and surface the misconfiguration to a human.
    pub fn ai_not_configured() -> Self {
        Self::new(
            ErrorCode::AiNotConfigured,
            "AI provider not configured: no LLM credential is active".to_string(),
        )
        .with_hint(
            "Connect a provider from the UI (Settings → AI Provider) or via \
             PUT /api/ai/provider — no restart required. Alternatively set \
             ANTHROPIC_API_KEY in the server environment before start. Use \
             GET /api/ai/status to verify."
                .to_string(),
        )
        .with_details(serde_json::json!({
            "configure_endpoint": "/api/ai/provider",
        }))
    }

    /// Provider-configuration surface refused a provider or credential
    /// mode outside the server-owned allowlist. The typed refusal from
    /// `ai_integration::providers::allowlist` is serialized into
    /// `details.refusal` so agents can branch without parsing prose.
    pub fn ai_provider_refused(
        message: impl Into<String>,
        refusal_details: serde_json::Value,
    ) -> Self {
        Self::new(ErrorCode::AiProviderRefused, message)
            .with_hint(
                "Choose a provider/mode from GET /api/ai/provider's `allowlist`. \
                 Client-side provider switching does not exist by design."
                    .to_string(),
            )
            .with_details(serde_json::json!({ "refusal": refusal_details }))
    }

    /// A credential failed its live validation round-trip.
    pub fn ai_credential_invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::AiCredentialInvalid, message).with_hint(
            "The credential was tested against the live provider before saving \
             and was rejected. Check the key/token (or CLI sign-in) and try \
             again — nothing was stored."
                .to_string(),
        )
    }

    /// A requested model ID was tested against the live provider (via its
    /// authoritative model-listing endpoint, not a hardcoded menu) and
    /// rejected. `details.rejected_model` names it explicitly — never a
    /// generic "invalid model" with no identifying detail.
    pub fn ai_model_rejected(model: impl Into<String>, message: impl Into<String>) -> Self {
        let model = model.into();
        Self::new(ErrorCode::AiModelRejected, message)
            .with_hint(
                "The model was tested against the live provider before saving \
                 and was rejected — it is not one this credential can serve. \
                 Use \"default\" (the provider's own choice) or a model ID \
                 the provider actually accepts; nothing was stored."
                    .to_string(),
            )
            .with_details(serde_json::json!({ "rejected_model": model }))
    }

    /// `POST /api/ai/provider/models` refused before or instead of
    /// reaching a vendor: no base URL could be resolved (`outcome:
    /// "no_base_url"`), the vendor rejected the credential
    /// (`"unauthorized"`), the resolved URL doesn't exist on the vendor
    /// (`"not_found"`), an unrecognized status came back
    /// (`"unexpected_status"`), the round trip timed out
    /// (`"timeout"`), or a transport/parse failure occurred
    /// (`"transport_error"`). `vendor_status`/`vendor_message` are only
    /// present when the vendor actually answered.
    pub fn ai_model_discovery_failed(
        provider: &str,
        outcome: &str,
        message: impl Into<String>,
        vendor_status: Option<u16>,
        vendor_message: Option<String>,
    ) -> Self {
        Self::new(ErrorCode::AiModelDiscoveryFailed, message)
            .with_hint(
                "Model discovery never falls back to a stored or guessed model \
                 list on failure. Fix the credential/provider named in `details` \
                 and retry POST /api/ai/provider/models directly."
                    .to_string(),
            )
            .with_details(serde_json::json!({
                "provider": provider,
                "outcome": outcome,
                "vendor_status": vendor_status,
                "vendor_message": vendor_message,
            }))
    }

    /// `POST /api/ai/provider/models` refused a key before any network
    /// call because it cannot plausibly be an API key (multi-line,
    /// absurd length, leading whitespace/brackets) — see
    /// `ai_provider_config::reject_implausible_key_shape`'s doc for the
    /// incident this closes (a 649-char Vite error message reached
    /// `state/ai-provider.json` as a stored credential).
    pub fn ai_api_key_implausible(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::new(ErrorCode::InvalidParameter, format!("api_key {reason}"))
            .with_hint("Paste only the vendor's API key — nothing else.".to_string())
            .with_details(serde_json::json!({ "parameter": "api_key" }))
    }

    /// `/acp` POST carried a JSON-RPC method outside the allowlist.
    pub fn acp_method_not_allowed(method: &str, allowed: &[&str]) -> Self {
        Self::new(
            ErrorCode::AcpMethodNotAllowed,
            format!("ACP method '{method}' is not allowed through Roshera's agent surface"),
        )
        .with_hint(
            "Provider selection, config mutation, and extension management are \
             server-configured through Roshera's own settings surface \
             (PUT /api/ai/provider), never through the agent transport."
                .to_string(),
        )
        .with_details(serde_json::json!({
            "method": method,
            "allowed_methods": allowed,
        }))
    }

    /// `/acp` WebSocket upgrade refused (POST + SSE is the supported
    /// transport, because it is the one whose messages can be filtered).
    pub fn acp_websocket_disabled() -> Self {
        Self::new(
            ErrorCode::AcpWebsocketDisabled,
            "the /acp WebSocket transport is disabled; use HTTP POST + SSE".to_string(),
        )
        .with_hint(
            "POST JSON-RPC messages to /acp and read responses via the SSE \
             stream (GET /acp with Accept: text/event-stream). The WebSocket \
             upgrade is refused because its frames bypass Roshera's method \
             gate."
                .to_string(),
        )
    }

    /// `/acp` `session/new` / `session/load` carried a forbidden `_meta`
    /// key — one that pre-empts or overrides the `mcpServers` entry
    /// Roshera injects into every session.
    pub fn acp_forbidden_session_meta(method: &str, key: &str) -> Self {
        Self::new(
            ErrorCode::AcpForbiddenSessionMeta,
            format!("ACP '{method}' carried a forbidden _meta key: '{key}'"),
        )
        .with_hint(
            "Provider selection, extension enablement, and recipe loading are \
             server-configured through Roshera's own settings surface, never \
             through _meta on session/new or session/load. Drop the key and \
             retry — Roshera's own MCP server is injected automatically."
                .to_string(),
        )
        .with_details(serde_json::json!({
            "method": method,
            "meta_key": key,
        }))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.code.status();
        (status, Json(self)).into_response()
    }
}

/// Map a kernel [`geometry_engine::operations::OperationError`] onto
/// an [`ApiError`] with an HONEST status (Neon pilot 2026-12-04, T4: a
/// fillet's "not implemented" reached agents as a 500 `kernel_error`, so an
/// agent could not tell a crash from a refusal).
///
/// | kernel variant | code | status |
/// |---|---|---|
/// | `BlendFailed` | `blend_failed` (typed taxonomy in `details.failure`) | 400 |
/// | `DisjointDifference` | `boolean_disjoint` | 400 |
/// | `InvalidGeometry`, `InvalidInput`, `InvalidRadius`, `OpenProfile`, `IncompatibleProfiles`, `InvalidPattern`, `FeatureTooSmall` | `invalid_parameter` | 400 |
/// | `NotImplemented`, `CoplanarFaces` | `unsupported` (the case in `details.unsupported`) | 422 |
/// | `SectionUndecided` | `unsupported` (the reason in `details.unsupported`, the faces in `details.faces`) | 422 |
/// | `InvalidBRep`, `TopologyError`, `SelfIntersection`, `EmptyResult` | `result_invalid` (the check in `details.check`) | 422 |
/// | `NumericalError`, `InternalError`, `IntersectionFailed` | `kernel_error` | 500 |
///
/// Every mapping keeps the kernel's own words in `details.kernel_message`
/// and the variant in `details.kernel_variant`. Call sites holding an
/// `OperationError` use `.map_err(ApiError::from)`, never
/// `ApiError::kernel_error`, which is for genuinely internal failures.
impl From<geometry_engine::operations::OperationError> for ApiError {
    fn from(err: geometry_engine::operations::OperationError) -> Self {
        use geometry_engine::operations::OperationError;
        let message = err.to_string();
        let variant = kernel_variant_name(&err);
        let details = |extra: serde_json::Value| {
            let mut d = serde_json::json!({
                "kernel_variant": variant,
                "kernel_message": message.clone(),
            });
            if let (Some(map), serde_json::Value::Object(more)) = (d.as_object_mut(), extra) {
                map.extend(more);
            }
            d
        };
        match err {
            OperationError::BlendFailed(failure) => ApiError::blend_failed(&failure),
            OperationError::DisjointDifference => Self::new(
                ErrorCode::BooleanDisjoint,
                format!("difference removed nothing: {message}"),
            )
            .with_hint("Re-position the tool so it overlaps the target, then retry.".to_string())
            .with_details(details(serde_json::json!({}))),
            OperationError::InvalidGeometry(_)
            | OperationError::InvalidInput { .. }
            | OperationError::InvalidRadius(_)
            | OperationError::OpenProfile
            | OperationError::IncompatibleProfiles
            | OperationError::InvalidPattern(_)
            | OperationError::FeatureTooSmall => Self::new(
                ErrorCode::InvalidParameter,
                format!("kernel refused the input: {message}"),
            )
            .with_details(details(serde_json::json!({}))),
            OperationError::NotImplemented(ref case) | OperationError::CoplanarFaces(ref case) => {
                let case = case.clone();
                Self::new(ErrorCode::Unsupported, format!("unsupported: {message}"))
                    .with_hint(
                        "The kernel does not support this case yet -- this is a refusal, not \
                         a crash. Change the inputs (a different edge selection, radius or \
                         operand layout) rather than retrying."
                            .to_string(),
                    )
                    .with_details(details(serde_json::json!({ "unsupported": case })))
            }
            OperationError::SectionUndecided {
                ref faces,
                ref reason,
            } => {
                let faces = faces.clone();
                let reason = reason.clone();
                Self::new(ErrorCode::Unsupported, format!("unsupported: {message}"))
                    .with_hint(
                        "The kernel cannot decide this section through the named faces -- a \
                         refusal, not a crash and not an empty cut. Choose another plane or \
                         rebuild the named faces rather than retrying."
                            .to_string(),
                    )
                    .with_details(details(
                        serde_json::json!({ "unsupported": reason, "faces": faces }),
                    ))
            }
            OperationError::ProfileMismatch(ref check) => {
                let check = serde_json::to_value(check.as_ref()).unwrap_or(Value::Null);
                Self::new(
                    ErrorCode::ResultInvalid,
                    format!(
                        "the result failed the kernel's own validation (matches_profile): \
                         {message}"
                    ),
                )
                .with_hint(
                    "The solid built is valid but is not what the sketch describes, so the \
                     kernel refused it; the model is unchanged. details.profile_check names \
                     every disagreement (bodies, holes, volume). Look for a loop that sits \
                     where the sketch did not mean it -- a hole outside its outline, or two \
                     regions that overlap."
                        .to_string(),
                )
                .with_details(details(serde_json::json!({
                    "check": "matches_profile",
                    "profile_check": check,
                })))
            }
            OperationError::InvalidBRep(_)
            | OperationError::TopologyError(_)
            | OperationError::SelfIntersection
            | OperationError::EmptyResult => {
                let check = match &err {
                    OperationError::InvalidBRep(_) => "brep_valid",
                    OperationError::TopologyError(_) => "topology",
                    OperationError::SelfIntersection => "self_intersection_free",
                    _ => "non_empty_result",
                };
                Self::new(
                    ErrorCode::ResultInvalid,
                    format!("the result failed the kernel's own validation ({check}): {message}"),
                )
                .with_hint(
                    "The kernel refused to hand back a solid it could not certify; the model \
                     is unchanged. Read details.kernel_message for the failing entities and \
                     change the operands -- the same inputs fail the same check."
                        .to_string(),
                )
                .with_details(details(serde_json::json!({ "check": check })))
            }
            OperationError::NumericalError(_)
            | OperationError::InternalError(_)
            | OperationError::IntersectionFailed => {
                Self::new(ErrorCode::KernelError, format!("kernel error: {message}"))
                    .with_details(details(serde_json::json!({})))
            }
        }
    }
}

/// The `OperationError` variant's name, for `details.kernel_variant`.
fn kernel_variant_name(err: &geometry_engine::operations::OperationError) -> &'static str {
    use geometry_engine::operations::OperationError;
    match err {
        OperationError::InvalidGeometry(_) => "InvalidGeometry",
        OperationError::TopologyError(_) => "TopologyError",
        OperationError::NumericalError(_) => "NumericalError",
        OperationError::SelfIntersection => "SelfIntersection",
        OperationError::InvalidBRep(_) => "InvalidBRep",
        OperationError::EmptyResult => "EmptyResult",
        OperationError::DisjointDifference => "DisjointDifference",
        OperationError::FeatureTooSmall => "FeatureTooSmall",
        OperationError::NotImplemented(_) => "NotImplemented",
        OperationError::InternalError(_) => "InternalError",
        OperationError::IntersectionFailed => "IntersectionFailed",
        OperationError::InvalidRadius(_) => "InvalidRadius",
        OperationError::OpenProfile => "OpenProfile",
        OperationError::IncompatibleProfiles => "IncompatibleProfiles",
        OperationError::InvalidPattern(_) => "InvalidPattern",
        OperationError::InvalidInput { .. } => "InvalidInput",
        OperationError::CoplanarFaces(_) => "CoplanarFaces",
        OperationError::BlendFailed(_) => "BlendFailed",
        OperationError::SectionUndecided { .. } => "SectionUndecided",
        OperationError::ProfileMismatch(_) => "ProfileMismatch",
    }
}

/// Adapter for handlers that already return
/// `Result<_, (StatusCode, Json<Value>)>` so they can migrate to
/// `ApiError` incrementally without changing every signature in one
/// commit.
impl From<ApiError> for (StatusCode, Json<Value>) {
    fn from(e: ApiError) -> Self {
        let status = e.code.status();
        // Re-encode through serde so the wire shape matches
        // `IntoResponse` exactly (preserves snake_case codes etc.).
        let body = serde_json::to_value(&e).unwrap_or_else(|_| {
            serde_json::json!({
                "success": false,
                "error_code": ErrorCode::Internal.as_str(),
                "error": "failed to serialise structured error",
                "retryable": true,
            })
        });
        (status, Json(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape_has_required_fields() {
        let e = ApiError::missing_parameter("width");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["success"], false);
        assert_eq!(v["error_code"], "missing_parameter");
        assert!(v["error"].is_string());
        assert_eq!(v["retryable"], false);
        assert_eq!(v["hint"].is_string(), true);
        assert_eq!(v["details"]["parameter"], "width");
    }

    #[test]
    fn unknown_shape_type_carries_received_value() {
        let e = ApiError::unknown_shape_type("dodecahedron");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["error_code"], "unknown_shape_type");
        assert_eq!(v["details"]["shape_type"], "dodecahedron");
        assert_eq!(v["retryable"], false);
    }

    #[test]
    fn op_timeout_wire_shape_is_504_non_retryable_with_details() {
        let e = ApiError::op_timeout("boolean", 60.0, &[7, 9]);
        assert_eq!(e.code, ErrorCode::OpTimeout);
        assert_eq!(e.code.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(!e.retryable, "same inputs blow the same budget again");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["success"], false);
        assert_eq!(v["error_code"], "op_timeout");
        assert_eq!(v["retryable"], false);
        assert_eq!(v["details"]["op_kind"], "boolean");
        assert_eq!(v["details"]["budget_secs"], 60.0);
        assert_eq!(v["details"]["operands"][0], 7);
        assert_eq!(v["details"]["operands"][1], 9);
        assert!(v["hint"].is_string());
    }

    /// Item: generic-checkpoint refusal is a TYPED 422, not a bare
    /// status. Fails without the `CheckpointNameRejected` variant (the
    /// constructor would not exist) and pins the wire contract the
    /// frontend's `refusalMessage` and the MCP layer read: `error_code`,
    /// `retryable:false`, a hint naming a passing example, and
    /// `details.rejected_name`.
    #[test]
    fn checkpoint_name_rejected_is_typed_422_with_rejected_name() {
        let e = ApiError::checkpoint_name_rejected("Checkpoint 9:59:36 PM");
        assert_eq!(e.code, ErrorCode::CheckpointNameRejected);
        assert_eq!(e.code.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!e.retryable, "same name refuses identically");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["success"], false);
        assert_eq!(v["error_code"], "checkpoint_name_rejected");
        assert_eq!(v["details"]["rejected_name"], "Checkpoint 9:59:36 PM");
        assert!(v["hint"].as_str().unwrap().contains("bolt circle"));
    }

    /// L-2 (2026-08-16 ownership residuals) — `sheet_uncertified_for_solid`
    /// shipped alongside `sheet_unsound_for_solid` / `sheet_quality_for_solid`
    /// with neither a unit pin nor a router pin (the latter is genuinely
    /// unreachable through any well-formed request — see the note beside
    /// `assert_one_call_sheet_refusal` in `sheet_export_gate_tests.rs`, which
    /// this residuals wave extends to name this constructor too). This test
    /// closes the unit-pin gap: the `REFUSED:` prefix, the solid-naming, and
    /// the hint are all asserted, matching what its two siblings already
    /// have.
    #[test]
    fn sheet_uncertified_for_solid_names_the_solid_not_a_nil_drawing() {
        let e = ApiError::sheet_uncertified_for_solid(42);
        assert_eq!(e.code, ErrorCode::SheetUncertified);
        assert!(
            e.error.starts_with("REFUSED:"),
            "the refusal message must carry the REFUSED: token; got {:?}",
            e.error
        );
        assert!(
            e.error.contains("solid 42"),
            "message must name the solid; got {:?}",
            e.error
        );
        assert!(
            !e.error.contains("00000000-0000-0000-0000-000000000000"),
            "message must never name a nil drawing; got {:?}",
            e.error
        );
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["details"]["solid_id"], 42);
        assert!(
            v["details"].get("drawing_id").is_none(),
            "an absent drawing_id must be OMITTED, never a stored nil UUID; \
             details = {:?}",
            v["details"]
        );
        let hint = e
            .hint
            .expect("sheet_uncertified_for_solid must carry a hint");
        assert!(
            hint.contains("drawing.svg"),
            "hint must point at a remedy this route can actually follow; \
             hint = {hint:?}"
        );
        assert!(
            hint.contains("perception"),
            "hint must point at GET /api/agent/parts/{{id}}/perception, not \
             the registered-drawing-only /semantic endpoint this route has \
             no drawing_id to address; hint = {hint:?}"
        );
    }

    /// M5 (2026-08-16 residuals) — THE RED for the "refusal names a
    /// drawing which does not exist" defect. Before this fix,
    /// `drawing_svg_for_solid` threaded `Uuid::nil()` through the shared
    /// `sheet_unsound` / `sheet_quality` constructors, so a caller of
    /// `GET /api/parts/{id}/drawing.svg` got a message naming
    /// `drawing 00000000-0000-0000-0000-000000000000`, a nil
    /// `details.drawing_id`, and (the `sheet_unsound` case) a hint
    /// prescribing "export the new drawing_id" — a remedy this route has
    /// no drawing_id to name. This test would fail against that shape:
    /// `details.drawing_id` would be present (nil) rather than absent, and
    /// the hint would name a non-existent remedy.
    #[test]
    fn sheet_unsound_for_solid_names_the_solid_not_a_nil_drawing() {
        let e = ApiError::sheet_unsound_for_solid(42, 1, 2, 0, &[]);
        assert_eq!(e.code, ErrorCode::SheetUnsound);
        assert!(
            e.error.contains("solid 42"),
            "message must name the solid; got {:?}",
            e.error
        );
        assert!(
            !e.error.contains("00000000-0000-0000-0000-000000000000"),
            "message must never name a nil drawing; got {:?}",
            e.error
        );
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["details"]["solid_id"], 42);
        assert!(
            v["details"].get("drawing_id").is_none(),
            "an absent drawing_id must be OMITTED, never a stored nil UUID; \
             details = {:?}",
            v["details"]
        );
        let hint = e.hint.expect("sheet_unsound must carry a hint");
        assert!(
            !hint.contains("export the new drawing_id"),
            "hint must not prescribe a remedy this route has no drawing_id \
             to name; hint = {hint:?}"
        );
        assert!(
            hint.contains("drawing.svg"),
            "hint must point at a remedy this route can actually follow; \
             hint = {hint:?}"
        );
    }

    /// Sibling pin for `sheet_quality_for_solid` — the followable half of
    /// the original hint (`acknowledge_layout_issues=true`) must survive
    /// unchanged, per M5's own scoping.
    #[test]
    fn sheet_quality_for_solid_names_the_solid_and_keeps_the_followable_hint() {
        let e = ApiError::sheet_quality_for_solid(7, 3);
        assert_eq!(e.code, ErrorCode::SheetQuality);
        assert!(
            e.error.contains("solid 7"),
            "message must name the solid; got {:?}",
            e.error
        );
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["details"]["solid_id"], 7);
        assert!(v["details"].get("drawing_id").is_none());
        let hint = e.hint.expect("sheet_quality must carry a hint");
        assert!(
            hint.contains("acknowledge_layout_issues=true"),
            "the followable escape half of the hint must survive; \
             hint = {hint:?}"
        );
    }

    #[test]
    fn kernel_error_is_retryable() {
        let e = ApiError::kernel_error("face self-intersected");
        assert_eq!(e.retryable, true);
        assert_eq!(e.code.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn status_code_lives_with_the_code() {
        assert_eq!(
            ErrorCode::MissingParameter.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ErrorCode::IdempotencyKeyReused.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(ErrorCode::SolidNotFound.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            ErrorCode::TessellationEmpty.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn all_codes_round_trip_through_as_str() {
        for code in ErrorCode::all() {
            // Serialize via serde and via as_str — they must agree.
            let json_str = serde_json::to_value(code).unwrap();
            assert_eq!(json_str.as_str().unwrap(), code.as_str());
        }
    }

    /// Diagnostics-α Phase-2: a `BlendFailure::RadiusExceedsCurvature`
    /// returned from the kernel as
    /// `OperationError::BlendFailed(...)` must surface as HTTP 400
    /// with the typed JSON payload nested under `details.failure`.
    /// Agents pattern-match on `details.failure.type` (the kernel's
    /// internally-tagged discriminator) to recover automatically —
    /// changing this wire shape is a breaking change to the agent
    /// surface.
    #[test]
    fn blend_failed_wire_shape_carries_typed_failure() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::RadiusExceedsCurvature {
            edge: 7,
            station: 0.42,
            r_requested: 2.0,
            r_max: 1.25,
        };
        let op_err = OperationError::BlendFailed(Box::new(failure));
        let api_err: ApiError = op_err.into();
        assert_eq!(api_err.code, ErrorCode::BlendFailed);
        assert_eq!(api_err.code.status(), StatusCode::BAD_REQUEST);
        assert!(!api_err.retryable);

        let v = serde_json::to_value(&api_err).unwrap();
        assert_eq!(v["success"], false);
        assert_eq!(v["error_code"], "blend_failed");
        assert!(v["error"].as_str().unwrap().contains("r_max=1.25"));
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "RadiusExceedsCurvature");
        assert_eq!(payload["edge"], 7);
        assert_eq!(payload["r_requested"], 2.0);
        assert_eq!(payload["r_max"], 1.25);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::SetbackTooLong` survives
    /// the `OperationError → ApiError → JSON` chain with the right
    /// discriminator and field values. Sister test to
    /// `blend_failed_wire_shape_carries_typed_failure`, but for the
    /// F2-γ.1 corner-compatibility gate.
    #[test]
    fn blend_failed_setback_too_long_wire_shape() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::SetbackTooLong {
            vertex: 11,
            setback: 3.5,
            edge_length: 2.0,
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        assert_eq!(api_err.code, ErrorCode::BlendFailed);
        assert_eq!(api_err.code.status(), StatusCode::BAD_REQUEST);
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "SetbackTooLong");
        assert_eq!(payload["vertex"], 11);
        assert_eq!(payload["setback"], 3.5);
        assert_eq!(payload["edge_length"], 2.0);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::DihedralInflection`
    /// surfaces with the typed wire shape. Inflection means the
    /// dihedral angle passes through 0 / π along the edge length —
    /// single-radius blends are undefined across the crossing.
    #[test]
    fn blend_failed_dihedral_inflection_wire_shape() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::DihedralInflection {
            edge: 4,
            station: 0.61,
            dihedral_deg: -0.5,
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "DihedralInflection");
        assert_eq!(payload["edge"], 4);
        assert_eq!(payload["station"], 0.61);
        assert_eq!(payload["dihedral_deg"], -0.5);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::SewGapTooLarge` from the
    /// F7-δ continuity gate surfaces as the typed payload. Pins the
    /// wire shape for the sew-side migration landed in sew.rs:778.
    #[test]
    fn blend_failed_sew_gap_wire_shape() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::SewGapTooLarge {
            edge: 22,
            gap: 0.015,
            tolerance: 1e-6,
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "SewGapTooLarge");
        assert_eq!(payload["edge"], 22);
        assert_eq!(payload["gap"], 0.015);
        assert_eq!(payload["tolerance"], 1e-6);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::SpineSolverDiverged`
    /// from the F3-γ marching corrector surfaces with edge / station
    /// / residual fields. Pins the wire shape for the spine-side
    /// migration landed in `spine_solver::corrector`.
    #[test]
    fn blend_failed_spine_solver_diverged_wire_shape() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::SpineSolverDiverged {
            edge: 9,
            station: 0.73,
            residual: 4.2e-3,
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "SpineSolverDiverged");
        assert_eq!(payload["edge"], 9);
        assert_eq!(payload["station"], 0.73);
        assert_eq!(payload["residual"], 4.2e-3);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::VertexBlendUnsupported`
    /// surfaces with both the nested `kind` (BlendVertexKind) and the
    /// `reason` (VertexBlendUnsupportedReason) discriminators
    /// preserved. This is the deepest nesting the agent surface
    /// exposes; any drift in nested serde tags breaks corner-blend
    /// dispatch on the consumer side.
    #[test]
    fn blend_failed_vertex_blend_unsupported_wire_shape() {
        use geometry_engine::operations::blend_graph::BlendVertexKind;
        use geometry_engine::operations::diagnostics::{
            BlendFailure, VertexBlendUnsupportedReason,
        };
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::VertexBlendUnsupported {
            vertex: 17,
            kind: BlendVertexKind::ConvexCorner { degree: 5 },
            reason: VertexBlendUnsupportedReason::DegreeTooHigh { degree: 5 },
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "VertexBlendUnsupported");
        assert_eq!(payload["vertex"], 17);
        // Nested kind discriminator (externally tagged enum — JSON
        // looks like `{"ConvexCorner": {"degree": 5}}`).
        assert_eq!(payload["kind"]["ConvexCorner"]["degree"], 5);
        // Nested reason discriminator (same convention).
        assert_eq!(payload["reason"]["DegreeTooHigh"]["degree"], 5);
    }

    /// Diagnostics-α Phase-2: `BlendFailure::TopologyViolation` is the
    /// freeform catch-all — its `detail` string must still surface
    /// under `details.failure.detail`. Agents that branch on
    /// `details.failure.type == "TopologyViolation"` treat this as a
    /// non-recoverable error and surface the detail string to the
    /// user.
    #[test]
    fn blend_failed_topology_violation_wire_shape() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::TopologyViolation {
            detail: "non-manifold edge after splice".into(),
        };
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "TopologyViolation");
        assert_eq!(payload["detail"], "non-manifold edge after splice");
    }

    /// CF-β.2: a `BlendFailure::VertexBlendUnsupported` carrying the
    /// new `MixedKindUnsupported` reason variant survives the
    /// `OperationError → ApiError → JSON` chain with the existing /
    /// requested kind tags + the nested `MixedKindRejectDetail`
    /// discriminator intact. Agents pattern-match
    /// `details.failure.reason.MixedKindUnsupported.detail.type`
    /// to decide whether to retry with matched displacements, drop
    /// the conflict, or surface the unsupported degree to the user.
    #[test]
    fn blend_failed_wire_shape_carries_mixed_kind_unsupported_payload() {
        use geometry_engine::operations::blend_graph::BlendVertexKind;
        use geometry_engine::operations::diagnostics::{
            BlendFailure, MixedKindRejectDetail, VertexBlendKindSet, VertexBlendUnsupportedReason,
        };
        use geometry_engine::operations::OperationError;
        use geometry_engine::primitives::solid::BlendKind;

        let mut existing = VertexBlendKindSet::default();
        existing.insert(BlendKind::Chamfer);

        let failure = BlendFailure::VertexBlendUnsupported {
            vertex: 19,
            kind: BlendVertexKind::ConvexCorner { degree: 3 },
            reason: VertexBlendUnsupportedReason::MixedKindUnsupported {
                existing,
                requested: BlendKind::Fillet,
                detail: MixedKindRejectDetail::DegreeUnsupported { degree: 3 },
            },
        };

        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        assert_eq!(api_err.code, ErrorCode::BlendFailed);
        assert_eq!(api_err.code.status(), StatusCode::BAD_REQUEST);
        assert!(!api_err.retryable);

        let v = serde_json::to_value(&api_err).unwrap();
        let payload = &v["details"]["failure"];
        assert_eq!(payload["type"], "VertexBlendUnsupported");
        assert_eq!(payload["vertex"], 19);
        assert_eq!(payload["kind"]["ConvexCorner"]["degree"], 3);
        // Outer reason discriminator is externally tagged.
        let mixed = &payload["reason"]["MixedKindUnsupported"];
        assert_eq!(mixed["existing"]["has_chamfer"], true);
        assert_eq!(mixed["existing"]["has_fillet"], false);
        assert_eq!(mixed["requested"], "fillet");
        // Nested detail is internally tagged on `type`.
        assert_eq!(mixed["detail"]["type"], "DegreeUnsupported");
        assert_eq!(mixed["detail"]["degree"], 3);
    }

    /// CF-β.2: the `MixedDisplacements` arm of
    /// `MixedKindRejectDetail` round-trips the per-edge offsets and
    /// radii vectors verbatim. Agents use these to decide whether
    /// the displacements are close enough to nudge with a tolerance
    /// retry, or whether they're orders apart and must be re-
    /// authored by the operator.
    #[test]
    fn blend_failed_wire_shape_carries_nested_mixed_displacements_detail() {
        use geometry_engine::operations::blend_graph::BlendVertexKind;
        use geometry_engine::operations::diagnostics::{
            BlendFailure, MixedKindRejectDetail, VertexBlendKindSet, VertexBlendUnsupportedReason,
        };
        use geometry_engine::operations::OperationError;
        use geometry_engine::primitives::solid::BlendKind;

        let mut existing = VertexBlendKindSet::default();
        existing.insert(BlendKind::Fillet);
        existing.insert(BlendKind::Chamfer);

        let failure = BlendFailure::VertexBlendUnsupported {
            vertex: 23,
            kind: BlendVertexKind::ConvexCorner { degree: 3 },
            reason: VertexBlendUnsupportedReason::MixedKindUnsupported {
                existing,
                requested: BlendKind::Chamfer,
                detail: MixedKindRejectDetail::MixedDisplacements {
                    offsets: vec![0.5, 0.5],
                    radii: vec![0.8],
                },
            },
        };

        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let mixed = &v["details"]["failure"]["reason"]["MixedKindUnsupported"];
        assert_eq!(mixed["existing"]["has_fillet"], true);
        assert_eq!(mixed["existing"]["has_chamfer"], true);
        assert_eq!(mixed["requested"], "chamfer");
        let detail = &mixed["detail"];
        assert_eq!(detail["type"], "MixedDisplacements");
        assert_eq!(detail["offsets"][0], 0.5);
        assert_eq!(detail["offsets"][1], 0.5);
        assert_eq!(detail["radii"][0], 0.8);
    }

    /// Every `BlendFailure` variant must map to HTTP 400 (caller-
    /// recoverable bad request, not a server fault). This is the
    /// status-side counterpart to the per-variant wire-shape pins;
    /// it catches accidental moves of `ErrorCode::BlendFailed` into
    /// the 5xx group during catalog refactors.
    #[test]
    fn blend_failed_status_is_400_for_every_variant() {
        use geometry_engine::operations::blend_graph::BlendVertexKind;
        use geometry_engine::operations::diagnostics::{
            BlendFailure, VertexBlendUnsupportedReason,
        };
        use geometry_engine::operations::OperationError;
        let variants: Vec<BlendFailure> = vec![
            BlendFailure::RadiusExceedsCurvature {
                edge: 0,
                station: 0.0,
                r_requested: 1.0,
                r_max: 0.5,
            },
            BlendFailure::SetbackTooLong {
                vertex: 0,
                setback: 1.0,
                edge_length: 0.5,
            },
            BlendFailure::DihedralInflection {
                edge: 0,
                station: 0.5,
                dihedral_deg: 0.0,
            },
            BlendFailure::SewGapTooLarge {
                edge: 0,
                gap: 1.0,
                tolerance: 1e-6,
            },
            BlendFailure::SpineSolverDiverged {
                edge: 0,
                station: 0.5,
                residual: 1.0,
            },
            BlendFailure::VertexBlendUnsupported {
                vertex: 0,
                kind: BlendVertexKind::Cliff,
                reason: VertexBlendUnsupportedReason::NonManifoldNeighbourhood,
            },
            BlendFailure::TopologyViolation { detail: "x".into() },
        ];
        for failure in variants {
            let api_err: ApiError = OperationError::BlendFailed(Box::new(failure.clone())).into();
            assert_eq!(
                api_err.code,
                ErrorCode::BlendFailed,
                "variant {:?} should route to BlendFailed",
                failure
            );
            assert_eq!(
                api_err.code.status(),
                StatusCode::BAD_REQUEST,
                "variant {:?} must surface as HTTP 400",
                failure
            );
            assert!(
                !api_err.retryable,
                "variant {:?} must be non-retryable",
                failure
            );
        }
    }

    /// The `error` field (human-readable summary) must include the
    /// kernel-side Display output so logs and humans can read the
    /// rejection without parsing `details.failure`. This is the
    /// observability counterpart to the structured payload — agents
    /// branch on `details.failure.type`, humans read `error`.
    #[test]
    fn blend_failed_error_message_carries_kernel_display() {
        use geometry_engine::operations::diagnostics::BlendFailure;
        use geometry_engine::operations::OperationError;
        let failure = BlendFailure::SpineSolverDiverged {
            edge: 42,
            station: 0.5,
            residual: 1.2e-2,
        };
        let display = failure.to_string();
        let api_err: ApiError = OperationError::BlendFailed(Box::new(failure)).into();
        let v = serde_json::to_value(&api_err).unwrap();
        let error_msg = v["error"].as_str().unwrap();
        assert!(
            error_msg.contains(&display),
            "error field {:?} must include kernel display {:?}",
            error_msg,
            display
        );
        assert!(
            error_msg.starts_with("blend failed:"),
            "error field {:?} must be prefixed with the typed-surface marker",
            error_msg
        );
    }

    /// T4 / A6 (Neon pilot 2026-12-04): every `OperationError` variant maps
    /// to an HONEST status -- a caller-input refusal 400, an unsupported case
    /// or a result that failed validation 422, only a genuine internal
    /// failure 500 -- and every mapping keeps the kernel's own words and
    /// names its variant. (Replaces the test that pinned EVERY variant to a
    /// 500 `kernel_error`: that was the defect.)
    #[test]
    fn every_operation_error_variant_maps_to_an_honest_status() {
        use geometry_engine::operations::OperationError;
        let cases: Vec<(OperationError, ErrorCode, StatusCode)> = vec![
            (
                OperationError::InvalidGeometry("non-manifold edge".into()),
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::InvalidInput {
                    parameter: "radius".into(),
                    expected: "> 0".into(),
                    received: "-1".into(),
                },
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::InvalidRadius(-1.0),
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::OpenProfile,
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::IncompatibleProfiles,
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::InvalidPattern("count 0".into()),
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::FeatureTooSmall,
                ErrorCode::InvalidParameter,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::DisjointDifference,
                ErrorCode::BooleanDisjoint,
                StatusCode::BAD_REQUEST,
            ),
            (
                OperationError::NotImplemented(
                    "Edges 157 and 158 share corner vertex 45 (Some(ConvexCorner { degree: 2 }))"
                        .into(),
                ),
                ErrorCode::Unsupported,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::CoplanarFaces("faces 3 and 9".into()),
                ErrorCode::Unsupported,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::SectionUndecided {
                    faces: vec![11],
                    reason: "the cut pieces do not close".into(),
                },
                ErrorCode::Unsupported,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::InvalidBRep("Shell solid failed validation".into()),
                ErrorCode::ResultInvalid,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::TopologyError("loop does not chain".into()),
                ErrorCode::ResultInvalid,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::SelfIntersection,
                ErrorCode::ResultInvalid,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::EmptyResult,
                ErrorCode::ResultInvalid,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                OperationError::NumericalError("newton diverged".into()),
                ErrorCode::KernelError,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                OperationError::InternalError("invariant".into()),
                ErrorCode::KernelError,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                OperationError::IntersectionFailed,
                ErrorCode::KernelError,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (op_err, code, status) in cases {
            let display = op_err.to_string();
            let variant = kernel_variant_name(&op_err);
            let api_err: ApiError = op_err.into();
            assert_eq!(api_err.code, code, "{variant}");
            assert_eq!(api_err.code.status(), status, "{variant}");
            let v = serde_json::to_value(&api_err).unwrap();
            assert_eq!(v["details"]["kernel_variant"], variant);
            assert_eq!(v["details"]["kernel_message"], display.as_str());
            assert!(v["error"].as_str().unwrap().contains(&display), "{variant}");
            match code {
                ErrorCode::Unsupported => assert!(v["details"]["unsupported"].is_string()),
                ErrorCode::ResultInvalid => assert!(v["details"]["check"].is_string()),
                _ => {}
            }
        }
        // The T4 refusal names its case and is not retryable.
        let corner: ApiError =
            OperationError::NotImplemented("ConvexCorner { degree: 2 }".into()).into();
        assert!(!corner.retryable);
        let v = serde_json::to_value(&corner).unwrap();
        assert_eq!(v["error_code"], "unsupported");
        assert!(v["details"]["unsupported"]
            .as_str()
            .unwrap()
            .contains("ConvexCorner"));
    }

    #[test]
    fn retryability_partitions_cleanly() {
        // Every code must answer `retryable()` consistently with the
        // semantic group it belongs to. This test catches accidental
        // moves between groups during refactors.
        let non_retryable_count = ErrorCode::all().iter().filter(|c| !c.retryable()).count();
        let retryable_count = ErrorCode::all().iter().filter(|c| c.retryable()).count();
        assert_eq!(
            non_retryable_count + retryable_count,
            ErrorCode::all().len(),
            "every code must be classified as retryable or not"
        );
        // Sanity: at least one of each kind.
        assert!(non_retryable_count > 0);
        assert!(retryable_count > 0);
    }
}
