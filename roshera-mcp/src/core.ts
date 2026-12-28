/**
 * Shared plumbing for every Roshera MCP tool module: the HTTP client (with
 * bounded timeouts), the ambient-perception pipeline (embedded-verdict reuse,
 * compact one-line verdicts), result helpers, and small geometry utilities.
 *
 * Server URL via ROSHERA_URL (default http://localhost:8081).
 */

import { AsyncLocalStorage } from "node:async_hooks";
import { z } from "zod";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
// Import cycle note: gates.ts imports `api` from this module; both imports
// are only dereferenced at call time (never during module evaluation) and
// both are hoisted function declarations, so the ESM cycle is benign.
import { currentOpenIntent } from "./gates.js";

export const BASE = process.env.ROSHERA_URL ?? "http://localhost:8081";

// Backend credential. The MCP authorization spec directs stdio servers
// (which this is) AWAY from OAuth and toward reading a credential from
// the environment, so the API key is taken from ROSHERA_API_KEY and sent
// as `Authorization: ApiKey <key>` — the scheme the backend's
// auth_middleware parses (session-manager verify_api_key).
//
// When ROSHERA_API_KEY is unset, no Authorization header is sent. That
// still works against a backend running the local insecure bypass
// (ROSHERA_DEV_INSECURE=1), but a default (secure) backend will reject
// every request with 401 — set ROSHERA_API_KEY when driving any backend
// that enforces authentication. Computed once at module load; changing
// the key requires an MCP reconnect (`/mcp`), which restarts this
// process and re-reads the environment.
//
// Fallback: `~/.roshera/api_key` (one line, the key), the same local-file
// convention as `~/.roshera/openrouter_key`. `.mcp.json` is tracked in git,
// so a key written there would be committed; the file keeps the secret out
// of the repository while the env var still wins when set.
function readKeyFile(): string | undefined {
  try {
    const key = readFileSync(join(homedir(), ".roshera", "api_key"), "utf8").trim();
    return key.length > 0 ? key : undefined;
  } catch {
    return undefined;
  }
}
const API_KEY = process.env.ROSHERA_API_KEY ?? readKeyFile();
export const AUTH_HEADERS: Record<string, string> = API_KEY
  ? { Authorization: `ApiKey ${API_KEY}` }
  : {};

/** This MCP process's agent-session id (see `scopeHeaders`). */
const AGENT_SESSION_ID = randomUUID();

// ─── HTTP helpers ──────────────────────────────────────────────────────

export class ApiError extends Error {
  constructor(message: string, public status: number, public body: string) {
    super(message);
  }
}

// Per-request timeout. A heavy kernel op (boolean over a complex part, fine
// tessellation, full re-cert) can legitimately take many seconds; the default
// is generous so we never abort a real computation, but it is bounded so a
// genuinely wedged backend surfaces as a clear 504 rather than hanging the
// agent forever. Override per process with ROSHERA_MCP_TIMEOUT_MS.
export const TIMEOUT_MS = (() => {
  const raw = process.env.ROSHERA_MCP_TIMEOUT_MS;
  const n = raw !== undefined ? Number(raw) : NaN;
  return Number.isFinite(n) && n > 0 ? n : 120000;
})();

// AMBIENT-PERCEPTION timeout — a SHORT, separate budget for the best-effort
// perception fetches (`/perception`, the part GET, the X-ray, the render) that
// run after every mutating op. These are advisory: a slow or wedged perception
// must NEVER hang the op the agent actually requested. Bounded tight so the op
// result returns promptly even if the perception layer is slow; on timeout the
// perception is simply omitted (the op result still stands). Override with
// ROSHERA_MCP_PERCEPTION_TIMEOUT_MS.
export const PERCEPTION_TIMEOUT_MS = (() => {
  const raw = process.env.ROSHERA_MCP_PERCEPTION_TIMEOUT_MS;
  const n = raw !== undefined ? Number(raw) : NaN;
  return Number.isFinite(n) && n > 0 ? n : 4000;
})();

/**
 * Intent provenance headers for one backend call. When an intent checkpoint
 * is open (gates.ts — the same state the intent gate enforces), every call
 * carries it so the backend's agent_intent_layer can scope it onto the
 * request task and the TimelineRecorder can stamp an IntentFacet onto the
 * kernel ops this request records. The name is free text (may contain
 * non-ASCII); HTTP header values must be ASCII, so it is URL-encoded here
 * and percent-decoded server-side. No open intent → no headers at all: an
 * absent intent stays absent on the wire, never defaulted.
 */
function intentHeaders(): Record<string, string> {
  const intent = currentOpenIntent();
  if (intent === null) return {};
  return {
    "X-Roshera-Intent": encodeURIComponent(intent.name),
    "X-Roshera-Intent-Turn": String(intent.turn),
  };
}

// ─── Session→document binding (2026-08-10) ──────────────────────────────
//
// Binds the goose session to its BIRTH document — the one active at process
// start — so a human opening another tab and switching the active document
// cannot silently retarget an in-flight agent mid-task. Read once at startup
// (index.ts fires `bindSessionDocument()` right after connect, alongside
// `consumeRegistry()`); every subsequent `api()` call carries it.
let boundDocument: string | null = null;

/**
 * Bind this process to a document -- only when one is PINNED.
 *
 * `ROSHERA_DOCUMENT` is an explicit pin (read at call time, so a caller can
 * set it programmatically before binding): every request then carries
 * `X-Roshera-Document`, and the server files the history it records under
 * that document. This is what parallel episodes use, each with its own part
 * model (`ROSHERA_PART`).
 *
 * Unpinned, NOTHING is bound, and the server files history under the open
 * document -- the same document whose model the geometry goes into. This
 * process used to discover and bind the document that was active at
 * startup; the geometry never followed that binding (it always goes to the
 * open document's model), so after the engineer switched tabs the agent's
 * parts landed in one document and their history in another. Found
 * 2026-11-12: an agent-built hub vanished on restart and its 20 events
 * polluted a scratch document.
 */
export async function bindSessionDocument(): Promise<void> {
  // A whitespace-only value is NOT a document id. Treating it as one would
  // put an empty `X-Roshera-Document` on every request, which the backend
  // reads as a malformed document reference (typed 400) rather than as the
  // absence the operator plainly meant.
  const pinned = process.env.ROSHERA_DOCUMENT?.trim();
  boundDocument = pinned ? pinned : null;
}

/** The bound-document header for one backend call, or `{}` when unbound. */
function documentHeaders(): Record<string, string> {
  return boundDocument === null ? {} : { "X-Roshera-Document": boundDocument };
}

// ─── Session→part binding (2026-08-14) ──────────────────────────────────
//
// The document pin above scopes the TIMELINE. It does not scope the live
// model: `ActiveModel` (api-server/src/part_mgr.rs:264, 276) routes on
// `X-Roshera-Part-Id` and falls back to the ONE global `AppState.model`
// whenever that header is absent (part_mgr.rs:291-296). So two processes with
// two distinct documents still built into, and read from, one shared
// `BRepModel` — measured on 8 concurrent episodes (2026-08-13): four sessions
// reported the same `part_id` 97 and three the same 101.
//
// `ROSHERA_PART` names the part document (`POST /api/parts`,
// part_mgr.rs:340-358) this process owns. It is SESSION SCOPING and is
// deliberately absent from the tool surface: the agent-facing `part_id`
// argument (`verify_part`, `list_parts`, every `/api/agent/parts/{id}` route)
// is a kernel integer `SolidId` naming one solid INSIDE the active model — a
// different type at a different scope. Two id spaces, and the UUID stays on
// the wire where the routing happens.
let boundPart: string | null = null;
let partBindChecked = false;

/**
 * Bind this process to the part document it owns.
 *
 * ONE source: `ROSHERA_PART`, an EXPLICIT pin read at call time (not at module
 * load) so a caller can set it programmatically before binding. There is no
 * discovery counterpart to `bindSessionDocument`'s active-document fetch,
 * because the backend has no notion of an "active part": `POST /api/parts` is
 * the only thing that mints one, and whoever called it is the only party that
 * knows which id belongs to this process.
 *
 * SYNCHRONOUS, and self-applied by `partHeaders()` on the first call that
 * needs it — `api()` assembles its headers synchronously, so the pin has to be
 * readable there without awaiting anything.
 *
 * Unpinned is LEGACY behaviour: no header goes out, the backend takes its
 * absent-header fallback, and every existing client plus the routes that are
 * not part-aware keep working byte-for-byte as before.
 */
export function bindSessionPart(): void {
  // A whitespace-only value is NOT a part id. An empty `X-Roshera-Part-Id`
  // is a malformed part reference the backend answers 400 to
  // (part_mgr.rs:298-308), not the absence the operator plainly meant.
  const pinned = process.env.ROSHERA_PART?.trim();
  boundPart = pinned ? pinned : null;
  partBindChecked = true;
}

/** The bound-part header for one backend call, or `{}` when unpinned. */
function partHeaders(): Record<string, string> {
  if (!partBindChecked) bindSessionPart();
  return boundPart === null ? {} : { "X-Roshera-Part-Id": boundPart };
}

/**
 * The session's scope for ONE backend call — the single source every request
 * uses, `api()` and the raw-fetch paths alike. A raw `fetch` that builds its
 * own headers drops the part pin (and resolves against the backend's legacy
 * global model), the document pin and the intent attribution; that is how
 * gdt_datum / gdt_fcf / labels / select_* / saveBinary worked before
 * 2026-11-04. Raw fetch is still right where a refusal BODY is the answer —
 * it just takes its headers from here.
 */
/**
 * The part-graph node this session builds (part_node_begin), sent as
 * `X-Roshera-Node` on every call until part_node_complete clears it. The
 * server refuses a node the approved target does not have, and refuses an
 * untagged geometry call on a part whose target is approved.
 */
let activeNode: string | null = null;

/** Set (or clear, with null) the node every call is made for. */
export function setActiveNode(node: string | null): void {
  activeNode = node !== null && node.trim().length > 0 ? node.trim() : null;
}

/** The node every call is made for, if one is begun. */
export function getActiveNode(): string | null {
  return activeNode;
}

function nodeHeaders(): Record<string, string> {
  return activeNode === null ? {} : { "X-Roshera-Node": activeNode };
}

export function scopeHeaders(): Record<string, string> {
  return {
    // Timeline attribution: the backend's agent_author_layer records
    // every kernel op from this request as Author::AIAgent("Claude"),
    // so agent-built features show amber Ⓒ in the Timeline strip.
    "X-Roshera-Agent": "Claude",
    // One id per MCP process. The server keeps per-agent rule state —
    // gate 6's built-but-unverified tally (api-server verification_scope) —
    // keyed by it, so one agent's unchecked work never blocks another's.
    "X-Roshera-Agent-Session": AGENT_SESSION_ID,
    // The reasoning session the guidance evidence is filed under (looks,
    // sections, decisions): the same one id per process.
    "X-Roshera-Session": AGENT_SESSION_ID,
    // Intent provenance: the open checkpoint phrase, when one exists.
    ...intentHeaders(),
    // Session→document binding: the birth-document id, when bound.
    ...documentHeaders(),
    // Session→part binding: the part document whose BRepModel this
    // process owns, when pinned. Absent → the backend's legacy model.
    ...partHeaders(),
    // The target node this session is building (part_node_begin), until
    // part_node_complete ends it: every geometry event is tagged with it.
    ...nodeHeaders(),
    // Credential (empty object when ROSHERA_API_KEY is unset).
    ...AUTH_HEADERS,
  };
}

/**
 * Read a raw-fetch response whose non-2xx body is a meaningful REFUSAL
 * (ambiguous selection, unknown label, missing name). A 2xx is the parsed
 * body; anything else is an `ApiError` carrying the full body text, so the
 * refusal reaches the agent as an error — never success-shaped — with its
 * detail (e.g. the candidate list) intact.
 */
export async function readRefusable(res: Response, what: string): Promise<any> {
  const text = await res.text();
  if (!res.ok) {
    throw new ApiError(`${what} → ${res.status}: ${text}`, res.status, text);
  }
  return text.length ? JSON.parse(text) : null;
}

/**
 * GET a binary body (a PNG) with the session's scope headers -- `api()`
 * parses JSON and cannot carry bytes. A non-2xx is an `ApiError` carrying the
 * server's (JSON) refusal text, exactly as `api()` reports one; a timeout is
 * a 504 the same way. The response headers come back for the caller to read.
 */
export async function apiBytes(
  path: string,
  timeoutMs: number = TIMEOUT_MS,
): Promise<{ bytes: Buffer; headers: Headers }> {
  let res: Response;
  try {
    res = await fetch(`${BASE}${path}`, {
      method: "GET",
      headers: scopeHeaders(),
      signal: AbortSignal.timeout(timeoutMs),
    });
  } catch (err) {
    const name = (err as { name?: string })?.name;
    if (name === "TimeoutError" || name === "AbortError") {
      throw new ApiError(`GET ${path} → timed out after ${timeoutMs}ms`, 504, "");
    }
    const msg = err instanceof Error ? err.message : String(err);
    throw new ApiError(`GET ${path} → network error: ${msg}`, 0, "");
  }
  if (!res.ok) {
    const text = await res.text();
    throw new ApiError(`GET ${path} → ${res.status}: ${text}`, res.status, text);
  }
  return { bytes: Buffer.from(await res.arrayBuffer()), headers: res.headers };
}

/** One call that would change something, as `api` was asked to make it. */
export interface HeldCall {
  method: string;
  path: string;
  body: unknown;
}

const heldCalls = new AsyncLocalStorage<HeldCall[]>();

/**
 * Run `run` with its changing calls held, not sent: each answers `{}` and is
 * returned beside what `run` returned. Reads go through.
 */
export async function holdCalls<T>(run: () => Promise<T>): Promise<{ result: T; calls: HeldCall[] }> {
  const calls: HeldCall[] = [];
  const result = await heldCalls.run(calls, run);
  return { result, calls };
}

export async function api(
  method: "GET" | "POST" | "PATCH" | "DELETE",
  path: string,
  body?: unknown,
  timeoutMs: number = TIMEOUT_MS,
): Promise<any> {
  const held = heldCalls.getStore();
  if (held && method !== "GET") {
    held.push({ method, path, body });
    return {};
  }
  let res: Response;
  try {
    res = await fetch(`${BASE}${path}`, {
      method,
      headers: {
        ...scopeHeaders(),
        ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
      },
      body: body !== undefined ? JSON.stringify(body) : undefined,
      // AbortSignal.timeout fires a TimeoutError after the budget; older
      // runtimes surface the abort as AbortError. Either way we map it to a
      // 504 so the agent gets an actionable message, not a raw stack. The
      // ambient-perception fetches pass the short PERCEPTION_TIMEOUT_MS.
      signal: AbortSignal.timeout(timeoutMs),
    });
  } catch (err) {
    const name = (err as { name?: string })?.name;
    if (name === "TimeoutError" || name === "AbortError") {
      throw new ApiError(
        `${method} ${path} → timed out after ${timeoutMs}ms (backend may still be computing a heavy op; raise ROSHERA_MCP_TIMEOUT_MS)`,
        504,
        "",
      );
    }
    const msg = err instanceof Error ? err.message : String(err);
    throw new ApiError(`${method} ${path} → network error: ${msg}`, 0, "");
  }
  const text = await res.text();
  if (!res.ok) {
    throw new ApiError(
      `${method} ${path} → ${res.status}: ${text}`,
      res.status,
      text,
    );
  }
  const parsed = text.length ? JSON.parse(text) : null;
  // EMBEDDED-PERCEPTION REUSE (no redundant round-trip / no double cert). Every
  // mutating geometry endpoint embeds a perception block: by DEFAULT the FULL
  // certificate (`sound` + `cert`), and on the `fast: true` opt-out only the
  // seed (`brep_valid`, `certificate: "not_run"`, NO verdict). Stash it so the
  // following perceive() reuses a CERTIFIED verdict instead of firing a second
  // GET /perception — and knows when the block was NOT a certificate, so it
  // fetches one instead. A body carrying a perception block always replaces
  // the stash (so a stale verdict for the same id cannot outlive a newer
  // uncertified op); GETs and perception-less POSTs never touch it.
  if (method !== "GET" && parsed && typeof parsed === "object") {
    const embedded = perceptionFromBody(parsed);
    if (embedded !== undefined) {
      // A lost-operation report rides on exactly ONE response (the backend
      // takes it when it reports it). A multi-call tool (cad_program,
      // boolean_many, drill_pattern, …) replaces this stash several times
      // before its single perceive(), so an unconsumed report is CARRIED onto
      // the replacement instead of being overwritten — perceive() consumes the
      // stash, so nothing is reported twice.
      const prev = lastEmbeddedPerception?.perception;
      if (Array.isArray(prev?.recording_failures) && prev.recording_failures.length > 0) {
        const mine = embedded.perception.recording_failures;
        embedded.perception.recording_failures = [
          ...prev.recording_failures,
          ...(Array.isArray(mine) ? mine : []),
        ];
      }
      if (typeof prev?.recording_failures_unlisted === "number") {
        embedded.perception.recording_failures_unlisted =
          prev.recording_failures_unlisted +
          (typeof embedded.perception.recording_failures_unlisted === "number"
            ? embedded.perception.recording_failures_unlisted
            : 0);
      }
      lastEmbeddedPerception = {
        id: parsed.solid_id ?? parsed.id ?? null,
        perception: embedded.perception,
        certified: embedded.certified,
      };
    }
  }
  // The id this mutating response NAMED, read from the same expression the
  // stash above uses so the two cannot disagree, and numeric-guarded because a
  // response whose `id` is a UUID string is not naming a kernel part
  // (`newestPartId` and `recordPartMutation` both speak the integer SolidId).
  // Recomputed — not reused from the stash — because the stash exists only when
  // the body also carried a perception, and these two consumers do not.
  if (method !== "GET") {
    const reportedId =
      parsed && typeof parsed === "object"
        ? ((parsed as any).solid_id ?? (parsed as any).id)
        : undefined;
    const numericId = typeof reportedId === "number" ? reportedId : null;
    // SET ON EVERY MUTATING CALL, including to `null`: a response that names no
    // part must CLEAR the previous one, or a checkpoint POST would leave the
    // id of some earlier op standing as "the part the last mutation produced".
    lastMutatedPartId = numericId;
    // IMAGE-FRESHNESS INVALIDATION: any mutating call invalidates the
    // whole-scene cache (scene_view); one that reports a specific part id also
    // invalidates that part's own cache (render_part/section_view). See the
    // "Image freshness" section below for why this hook lives here.
    recordGlobalMutation();
    if (numericId !== null) recordPartMutation(numericId);
  }
  return parsed;
}

// ─── Document-unit cache (display-only; geometry stays mm-native) ──────

/**
 * Display-unit facts for the current document. Null until first use or a
 * document_units tool call. Refreshed whenever document_units GETs or PATCHes
 * the endpoint; lazily populated on the first compactVerdict call via a
 * best-effort GET (PERCEPTION_TIMEOUT_MS budget; failure stays null so the
 * fallback mm path is unchanged).
 *
 * Precision table (drafting convention, mirrors kernel units.rs):
 *   mm  → 1 dp   (today's compact verdict format)
 *   cm  → 3 dp
 *   m   → 4 dp   (kernel formatter parity)
 *   in  → 3 dp
 *   ft  → 4 dp   (kernel formatter parity)
 *
 * Volume converts as mm³ × perMm³ (perMm = the unit-per-millimetre factor).
 */
export interface DocumentUnitInfo {
  token: string;   // "mm" | "cm" | "m" | "in" | "ft"
  suffix: string;  // display suffix, same as token
  perMm: number;   // how many of this unit equals 1 mm
  dp: number;      // decimal places for volume display
}

const UNIT_TABLE: Record<string, Omit<DocumentUnitInfo, "token">> = {
  mm: { suffix: "mm", perMm: 1,            dp: 1 },
  cm: { suffix: "cm", perMm: 0.1,          dp: 3 },
  m:  { suffix: "m",  perMm: 0.001,        dp: 4 },
  in: { suffix: "in", perMm: 1 / 25.4,     dp: 3 },
  ft: { suffix: "ft", perMm: 1 / 304.8,    dp: 4 },
};

/** Cached document unit; null = unknown (will fetch lazily). */
let documentUnit: DocumentUnitInfo | null = null;
/** True while a lazy fetch is in flight — prevents parallel stampede. */
let documentUnitFetching = false;

/**
 * Called by the document_units tool to prime or update the cache after any
 * GET or PATCH. `token` is the unit string returned by the backend.
 */
export function setDocumentUnitCache(token: string): void {
  const entry = UNIT_TABLE[token];
  if (entry) documentUnit = { token, ...entry };
}

/**
 * Best-effort lazy fetch of the document unit. Fires at most once at a time.
 * On failure, leaves `documentUnit` null (compact verdict falls back to mm).
 */
async function fetchDocumentUnitOnce(): Promise<void> {
  if (documentUnit !== null || documentUnitFetching) return;
  documentUnitFetching = true;
  try {
    const r = await api("GET", "/api/document/units", undefined, PERCEPTION_TIMEOUT_MS);
    if (r && typeof r.unit === "string") setDocumentUnitCache(r.unit);
  } catch {
    // best-effort: fallback stays mm
  } finally {
    documentUnitFetching = false;
  }
}

/**
 * Format a raw mm³ volume value for display in the document unit.
 * Falls back to today's `vol=...mm³` when the unit is unknown.
 */
export function formatVolume(mm3: number): string {
  const u = documentUnit;
  if (!u || u.token === "mm") return `vol=${mm3.toFixed(1)}mm³`;
  const converted = mm3 * Math.pow(u.perMm, 3);
  return `vol=${converted.toFixed(u.dp)}${u.suffix}³`;
}

// ─── Embedded-perception reuse (no double certification) ───────────────

/**
 * The perception verdict carried by the most recent mutating response.
 * `perceive()` consumes this in preference to re-fetching /perception, so the
 * agent sees the SAME verdict the REST op computed — never a redundant re-fetch.
 */
let lastEmbeddedPerception: {
  id: number | null;
  perception: any;
  /** True only when the block carried the FULL certificate (`cert`). */
  certified: boolean;
} | null = null;

/**
 * Project a raw mutating response into the shape `perceive()` returns, and say
 * whether it is a CERTIFIED verdict.
 *
 * It is certified only when the full `cert` rode with it — which the DEFAULT
 * op response always carries (`certified_response` in api-server main.rs). A
 * block without `cert` is the `fast: true` seed: B-Rep validity is one
 * conjunct of soundness, not soundness, so such a block has NO verdict here
 * (`sound: null`), whatever its keys say — an older server wrote `sound` from
 * B-Rep validity alone on exactly that path. perceive() then fetches the real
 * certificate instead of reusing this block. Returns `undefined` when the
 * response carries no perception block at all.
 *
 * The expensive certificate dimensions (manifold, shells_outward,
 * self_intersection_free, tessellation/mesh-quality) are present ONLY when a
 * full `cert` was embedded; otherwise they are reported `null` ("not
 * computed"). They are never fabricated.
 */
function perceptionFromBody(r: any): { perception: any; certified: boolean } | undefined {
  if (!r || typeof r !== "object") return undefined;
  const cert = r.cert ?? r.perception?.cert ?? null;
  const soundRaw = r.sound ?? r.perception?.sound;
  const brepRaw = r.brep_valid ?? r.perception?.brep_valid ?? r.valid ?? r.perception?.valid;
  const marker = r.certificate ?? r.perception?.certificate;
  // No perception block at all — nothing to stash.
  if (cert === null && soundRaw === undefined && brepRaw === undefined && marker === undefined) {
    return undefined;
  }
  const certified = cert !== null && typeof cert === "object" && marker !== "not_run";
  // Certified: the embedded full verdict (the top-level `sound` IS `cert.sound`
  // on that path). Uncertified: no verdict — never promoted from B-Rep validity.
  const sound = certified ? (soundRaw ?? cert.sound) === true : null;
  // Edge counts and watertightness from an uncertified block are not read: an
  // older server wrote `open_edges: 0` / `watertight` there without measuring.
  const fromCertified = (v: unknown) => (certified ? v : undefined);
  const perception = {
    sound,
    brep_valid: cert?.brep_valid ?? brepRaw ?? null,
    watertight:
      cert?.watertight ?? fromCertified(r.watertight ?? r.perception?.watertight) ?? null,
    // Full-cert-only dimensions: null when no cert was embedded (cheap path) —
    // explicitly "not certified on the hot path", never a fabricated verdict.
    manifold: cert?.manifold ?? null,
    // Every shell faces out of the material (bodies enclose positive volume,
    // voids negative); the witness names each shell that does not.
    shells_outward: cert?.shells_outward ?? null,
    misoriented_shells: cert?.misoriented_shells ?? null,
    self_intersection_free: cert?.self_intersection_free ?? null,
    construction_consistent: cert?.construction_consistent ?? null,
    labels_consistent: cert?.labels_consistent ?? null,
    tessellation_clean: cert?.tessellation_clean ?? null,
    mesh_quality_clean: cert?.mesh_quality_clean ?? null,
    euler_characteristic: cert?.euler_characteristic ?? null,
    // Dual-eye gate — null on cheap hot path (cert not run), real tri-state when
    // full cert is embedded (verify:true opt-in). Never fabricated.
    eyes_consistent: cert?.eyes_consistent ?? null,
    // Topology certificate (B-Rep vs mesh Betti numbers) — full cert only.
    topology_consistent: cert?.topology_consistent ?? null,
    topology: cert?.topology ?? null,
    open_edges:
      fromCertified(r.open_edges ?? r.perception?.open_edges) ?? cert?.boundary_edges ?? null,
    nonmanifold_edges:
      fromCertified(r.nonmanifold_edges ?? r.perception?.nonmanifold_edges) ??
      cert?.nonmanifold_edges ??
      null,
    dims: r.dims ?? r.perception?.dims ?? null,
    // Cheap structural facts the op now returns inline; backfilled by perceive()
    // from a light part GET only if absent.
    face_count: r.face_count ?? r.perception?.face_count ?? null,
    volume: r.volume ?? r.perception?.volume ?? null,
    errors: cert?.errors ?? null,
    cert: cert ?? undefined,
    // DOCUMENT-level durability disclosure, present ONLY when the backend's
    // response carried one (a QUARANTINED document — see `/perception`'s
    // `durability` field). Never fabricated; absent means nothing withheld.
    // `r.perception?.durability` is what makes this reachable on the
    // embedded-reuse path too: a mutating op's OWN response (`certified_response`
    // in main.rs) now embeds `durability` at `body.perception.durability` on a
    // quarantined document, so `r` being the raw mutating body (not just a
    // `/perception`-shaped response) already carries it here.
    durability: r.durability ?? r.perception?.durability ?? undefined,
    // RECORDING disclosure — operations an EARLIER call's kernel op recorded
    // that were then LOST (refused append: their branch was retired; refused
    // persist: in memory only). The api-server reports each loss exactly once,
    // on the next mutating response (`certified_response`, main.rs), so
    // dropping the key here would make the loss reach no agent at all.
    // Passed through verbatim; absent means nothing was lost.
    recording_failures:
      r.recording_failures ?? r.perception?.recording_failures ?? undefined,
    recording_failures_unlisted:
      r.recording_failures_unlisted ?? r.perception?.recording_failures_unlisted ?? undefined,
    // FIDELITY — "is the geometry you asked for the geometry you got?", carried
    // through VERBATIM. The kernel measures it and the api-server attaches the
    // block to the mutating op's OWN response at `body.perception.fidelity`
    // (`attach_fidelity`, api-server/src/main.rs:1326-1336; block shape
    // `fidelity_json`, main.rs:1247-1314; call sites: cylinder main.rs:4237,
    // box 4456, revolve 5361, loft 6026). This fixed-key rebuild used to drop
    // it, so the one signal that says a CERTIFIED SOUND solid is not the shape
    // that was requested (the loft that shipped sound at 9.97% short) never
    // reached an agent at all.
    //
    // Passed through UNTOUCHED — never re-derived, never defaulted. `??
    // undefined` is what preserves ABSENCE: an op with nothing measurable
    // attaches no block (main.rs:1330-1332 returns early on an empty report)
    // and `JSON.stringify` then omits the key entirely, which is the honest
    // report. Inventing an empty block, or a `fidelity_ok: true` over a report
    // that deliberately omitted it (main.rs:1276-1279), would be the silent
    // pass this disclosure exists to end.
    fidelity: r.fidelity ?? r.perception?.fidelity ?? undefined,
    // WHAT CHANGED, by persistent id: faces and solids this operation created,
    // deleted and modified (`change_ledger`, api-server). The ids are the ones
    // to act on next -- "fillet the face you just made" needs no re-query.
    // Passed through verbatim; `baseline: false` means the model's first
    // report, with nothing to compare against -- not "nothing changed".
    changes: r.changes ?? r.perception?.changes ?? undefined,
    // THE PART GRAPH's delta, on a part with a target: the nodes whose
    // status changed with their measured checks, progress, what is ready
    // next, unplanned geometry. Passed through verbatim; absent on a part
    // with no target.
    part_graph: r.part_graph ?? r.perception?.part_graph ?? undefined,
    verdict: certified
      ? ((r.verdict ?? r.perception?.verdict) ??
        (sound ? "SOUND — full kernel certificate clean" : "UNSOUND — see verify_part"))
      : NO_VERDICT_TEXT,
  };
  return { certified, perception };
}

/** The verdict text of a perception that carries no certified verdict. */
const NO_VERDICT_TEXT =
  "NO VERDICT — the full kernel certificate did not run for this result; verify_part to certify";

/**
 * The soundness verdict a perception-shaped body states, and nothing more:
 * its `sound` when that is a boolean; `false` when it states no `sound` but
 * its B-Rep check FAILED (an invalid B-Rep cannot be sound); otherwise `null`
 * — no verdict. A valid B-Rep is never promoted to `sound: true`.
 */
export function statedSoundness(p: any): boolean | null {
  if (typeof p?.sound === "boolean") return p.sound;
  if (p?.brep_valid === false || p?.valid === false) return false;
  return null;
}

export function ok(data: unknown) {
  const content: any[] = [
    { type: "text" as const, text: JSON.stringify(data, null, 2) },
  ];
  return { content };
}

/**
 * THE TWO ID SPACES, said where an agent reads them. A part has an integer
 * `part_id` (the kernel SolidId: list_parts, render/inspect/label/GD&T tools)
 * and a string `object_uuid` (the scene identity: boolean, shell, transform,
 * export, assembly tools). Every create/boolean result carries both, and a
 * boolean mints a NEW part_id while keeping the base's object_uuid. The full
 * rule is in the server `instructions` (index.ts); these are the per-parameter
 * reminders.
 */
export const PART_ID_DOC = "integer part_id (list_parts), not object_uuid";
export const UUID_NOTE = "not the integer part_id";
export const ID_SPACES_INSTRUCTIONS =
  "Ids: a part has an integer part_id (list_parts; render/inspect/label/GD&T tools) and a string " +
  "object_uuid (boolean, shell, transform, export, assembly tools). Every create/boolean result " +
  "returns both; a boolean mints a NEW part_id and keeps the base's object_uuid. Units: mm; angles " +
  "in degrees where the parameter says _deg, radians only where a schema says radians.";

/**
 * The `confirm` argument every destructive tool takes. Optional in the
 * schema so a bare call reaches the handler and is refused TYPED (with the
 * reason and the fix) instead of failing schema validation with a generic
 * message.
 */
export const CONFIRM = z
  .boolean()
  .optional()
  .describe("must be true");

/**
 * The typed refusal for a destructive call made without `confirm: true`.
 * Nothing is sent to the server. `refused: true` lets the refusal cache and
 * cad_program treat it like any other refusal (cad_program stops at it).
 */
export function confirmationRequired(tool: string, destroys: string) {
  const payload = {
    refused: true,
    error_code: "confirmation_required",
    tool,
    reason: `${tool} ${destroys}; call it again with confirm: true to run it`,
    retryable: false,
    hint: "say confirm: true only when destroying this work is what the user asked for",
  };
  return {
    content: [{ type: "text" as const, text: JSON.stringify(payload, null, 2) }],
    isError: true as const,
    structuredContent: payload,
  };
}

/**
 * `result` with its first JSON text block ALSO carried as `structuredContent`
 * — the typed facts a client can read without re-parsing prose. The text
 * block is unchanged (cad_program's ledger and older clients read it).
 */
export function withStructured<T extends { content: any[] }>(
  result: T,
): T & { structuredContent?: Record<string, unknown> } {
  for (const c of result.content) {
    if (c?.type !== "text" || typeof c.text !== "string") continue;
    try {
      const data = JSON.parse(c.text);
      if (data && typeof data === "object" && !Array.isArray(data)) {
        return { ...result, structuredContent: data };
      }
    } catch {
      // not JSON — keep looking
    }
  }
  return result;
}

/**
 * Parsed shape of the backend's structured error catalog wire body
 * (`api-server/src/error_catalog.rs` — `ApiError`'s `Serialize` impl):
 * `{ success: false, error_code, error, retryable, hint?, details? }`.
 * `error_code` is the field this parser treats as load-bearing: the
 * catalog's own module doc says the prose `error` field is "free to
 * evolve" but changing/removing a variant is a versioned break, so
 * `error_code` is the stable thing to branch on, not substrings of `error`.
 */
interface CatalogError {
  error_code: string;
  retryable: boolean;
  details?: unknown;
  hint?: string;
}

/**
 * Parse `ApiError.body` as the backend's typed error catalog wire shape.
 * Returns `null` for anything that isn't catalog-shaped: a non-JSON body
 * (a plain-text 500, a stub test backend that answers with raw text), a
 * JSON body with no `error_code`, or a client-constructed `ApiError` that
 * never reached the backend at all (the timeout/network branches in
 * `api()` above always pass `body: ""`). Never throws — a parse failure
 * degrades to "no structured error" rather than breaking error handling
 * itself, which would be the one place a crash is least affordable.
 */
function parseCatalogError(body: string): CatalogError | null {
  if (!body) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(body);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const o = parsed as Record<string, unknown>;
  if (typeof o.error_code !== "string") return null;
  return {
    error_code: o.error_code,
    retryable: o.retryable === true,
    details: "details" in o ? o.details : undefined,
    hint: typeof o.hint === "string" ? o.hint : undefined,
  };
}

/**
 * A value change refused because a PERSON must approve it (backend policy
 * `authority.agent_value_needs_human`, 2026-11-30): the refusal opened an
 * approval request (`details.approval_request`). The agent is told the
 * request id, that the person approves it in the Roshera app, and to call
 * the same tool again with the same arguments plus `approval_request_id`.
 * `null` for any other failure (the caller falls back to its own path).
 * Used by `drawing_set_dimension` and `timeline_mould`.
 */
export function approvalRequestRefusal(e: unknown): {
  content: { type: "text"; text: string }[];
  isError: true;
  structuredContent: Record<string, unknown>;
} | null {
  if (!(e instanceof ApiError) || e.status !== 403) return null;
  const catalog = parseCatalogError(e.body);
  if (catalog?.error_code !== "policy_denied") return null;
  const details = (catalog.details ?? {}) as Record<string, any>;
  const request = details.approval_request as Record<string, any> | undefined;
  const id = typeof request?.id === "string" ? request.id : null;
  if (id === null) return null;
  const what = typeof request?.summary === "string" && request.summary ? ` (${request.summary})` : "";
  const text =
    `REFUSED by policy authority.agent_value_needs_human: changing this value is the ` +
    `engineer's decision, and nothing was changed. Approval request ${id} is waiting for ` +
    `them${what}. Ask the person to approve request ${id} in the Roshera app, then call ` +
    `this tool again with the same arguments plus approval_request_id: "${id}". It ` +
    `confirms this one change, once.`;
  return {
    content: [{ type: "text" as const, text }],
    isError: true as const,
    structuredContent: {
      reason: text,
      error_code: "policy_denied",
      retryable: false,
      approval_request_id: id,
      approval_request: request,
      details,
    },
  };
}

/**
 * Compute a legible, structured-data-driven retry hint for the one catalog
 * code whose backend constructor deliberately carries NO `hint`:
 * `ApiError::blend_failed` (error_catalog.rs) is the only named constructor
 * that never calls `.with_hint(...)` — because the useful remediation is
 * arithmetic over `details.failure`, not prose the server could usefully
 * phrase once for every `BlendFailure` variant. So this MCP client computes
 * it instead of guessing from message text.
 *
 * Only `RadiusExceedsCurvature` (geometry-engine's `BlendFailure`,
 * `operations/diagnostics.rs`) carries an `r_max` an agent can act on
 * directly with one arithmetic step. `type` is documented there as part of
 * the wire contract ("changing it is a breaking change to the agent
 * surface"), so branching on it is as stable as branching on `error_code`
 * itself. Every other variant (`SetbackTooLong`, `DihedralInflection`,
 * `VertexBlendUnsupported`, `TopologyViolation`, …) returns `null` here and
 * falls through to the raw message / `errorHint` path below rather than
 * fabricate a radius that was never computed for it.
 */
function blendFailureHint(details: unknown): string | null {
  if (!details || typeof details !== "object") return null;
  const failure = (details as Record<string, unknown>).failure;
  if (!failure || typeof failure !== "object") return null;
  const f = failure as Record<string, unknown>;
  if (f.type !== "RadiusExceedsCurvature") return null;
  const rMax = f.r_max;
  if (typeof rMax !== "number") return null;
  const rReq = typeof f.r_requested === "number" ? f.r_requested : null;
  const edge = typeof f.edge === "number" ? ` at edge ${f.edge}` : "";
  const station =
    typeof f.station === "number" ? ` (station ${f.station.toFixed(3)})` : "";
  const requested = rReq !== null ? `requested radius ${rReq}mm exceeds` : "the requested radius exceeds";
  return (
    `${requested} the local curvature limit${edge}${station} — retry with ` +
    `radius ≤ ${rMax}mm (r_max), or pass edge_ids to blend only the ` +
    `edges that fit at the larger radius.`
  );
}

export function fail(e: unknown) {
  const msg = e instanceof Error ? e.message : String(e);
  const catalog = e instanceof ApiError ? parseCatalogError(e.body) : null;
  // Hint precedence: a computed structured hint (exact, derived from typed
  // `details` — today only blend_failed/RadiusExceedsCurvature) beats the
  // backend's own `hint` (still prose, but STABLE prose the server authored
  // specifically for this code) beats `errorHint`'s substring match below
  // (the only tier still coupled to `error` text the catalog's own doc says
  // is free to evolve).
  const structuredHint =
    catalog?.error_code === "blend_failed"
      ? blendFailureHint(catalog.details)
      : null;
  const hint = structuredHint ?? catalog?.hint ?? errorHint(msg);
  const result: {
    content: { type: "text"; text: string }[];
    isError: true;
    structuredContent?: Record<string, unknown>;
  } = {
    content: [
      {
        type: "text" as const,
        text: hint ? `ERROR: ${msg}\nHINT: ${hint}` : `ERROR: ${msg}`,
      },
    ],
    isError: true as const,
  };
  if (catalog) {
    // MCP's own structured-output carrier (`CallToolResult.structuredContent`
    // in the SDK's types.js). It survives with no `outputSchema` declared on
    // these tools — `McpServer.validateToolOutput` returns immediately when
    // `tool.outputSchema` is absent, and skips validation entirely on
    // `isError` results regardless — and is returned to the wire verbatim
    // (the CallToolRequestSchema handler does `return result;` with no
    // stripping), so an agent can read `error_code` / `retryable` / `details`
    // as typed fields instead of re-parsing `content[0].text` prose the way
    // every caller of this function had to before.
    result.structuredContent = {
      // The refusal-card wire shape (roshera-app/src/lib/blackboard-cards.ts
      // `refusalCardSchema`): `reason` is the backend message VERBATIM, so
      // this object validates as a `roshera:refusal` payload — the agent
      // (per .goosehints "payload EXACTLY as returned") or the app's
      // cardFenceForPayload can fence it unchanged, carrying error_code /
      // retryable / hint all the way to the rendered card.
      reason: msg,
      error_code: catalog.error_code,
      retryable: catalog.retryable,
      ...(hint !== null ? { hint } : {}),
      ...(catalog.details !== undefined ? { details: catalog.details } : {}),
    };
  }
  return result;
}

/**
 * Translate a common kernel refusal into ONE actionable next step. The kernel
 * refuses rather than ship bad geometry (the moat); this turns its terse,
 * correct error into guidance the agent can act on. Returns null when the raw
 * message is already clear.
 *
 * FALLBACK TIER ONLY (see `fail()` above): reached when the response body
 * carried no `error_code` at all (a client-constructed timeout/network
 * `ApiError`, whose `body` is always `""`; or a raw non-catalog 500) or a
 * catalog `error_code` this module does not yet special-case. Every branch
 * below is matched against `error` prose the catalog's own doc (`error_catalog.rs`
 * lines 10-11) declares free to evolve — `test/structured_errors.test.mjs`
 * pins the still-live producer phrases so a backend rename breaks loudly here
 * instead of silently degrading hint quality.
 */
function errorHint(msg: string): string | null {
  const m = msg.toLowerCase();
  if (
    m.includes("invalidradius") ||
    (m.includes("radius") && m.includes("not greater"))
  )
    return "radius is non-positive or larger than an edge's available corner room — retry with a smaller radius, or pass explicit edge_ids to blend only the edges that fit.";
  if (m.includes("self-intersect") || m.includes("self intersect"))
    return "the result would self-intersect — reduce the radius/distance, or apply the blend to fewer edges.";
  if (m.includes("not found in any face") || m.includes("3-valent corner"))
    return "an edge could not be blended at a degenerate corner — try a smaller radius or a subset of edges; if it persists the part topology needs healing.";
  if (m.includes("disjoint"))
    return "the two solids do not touch, so the boolean would change nothing — check both placements with get_part (world center + dimensions, mm) and move one with transform before retrying.";
  if (m.includes("stale") || m.includes("has been mutated"))
    return "the part changed since its last full verification — run verify_part({part_id}) to re-certify, then retry this call.";
  if (
    m.includes("unsound") ||
    m.includes("non-manifold") ||
    m.includes("not certified")
  )
    return "the kernel produced an unsound result and refused it (the moat held) — inspect with verify_part / ground_truth; do NOT assume the geometry is valid.";
  // The server answers 429 for two different reasons (auth_middleware.rs),
  // and they want different next steps. Most specific first.
  if (m.includes("rate_limit_exceeded"))
    return "rate limited for a few seconds, not refused: too many requests in the last minute (the server's per-minute limiter, separate from the key's hourly budget). Wait a few seconds and retry the same call. A cad_program sends one request per op and more for its checks, so split a very long program into shorter ones. Do not replace the key or reconnect.";
  if (m.includes("api_key_rate_limited"))
    return "rate limited, not refused: the key is valid but has used its request budget for now — wait the seconds the message names, then retry the same call. Do not replace the key or reconnect.";
  if (m.includes("429"))
    return "rate limited, not refused: the server answered 429 without saying which limit. Wait a few seconds and retry the same call; if it repeats, wait longer. Do not replace the key or reconnect.";
  if (m.includes("401") || m.includes("unauthorized"))
    return "the backend refused the credential — set ROSHERA_API_KEY to a valid key and reconnect the MCP (the key is read once at process start).";
  if (m.includes("no live solid") || m.includes("not found"))
    return "that id no longer names a live solid: every mutating op (boolean, shell, blend) MINTS a NEW id and CONSUMES its inputs, and its result carries the current object_uuid + part_id. Chain off your most recent op result, or call list_parts for the current integer ids.";
  return null;
}

/** Fetch a part's placement so create-tools can echo where things landed. */
export async function placement(partId: number) {
  try {
    const r = await api("GET", `/api/agent/parts/${partId}`);
    return {
      center_world: r?.location?.center_world ?? null,
      dimensions_world: r?.location?.dimensions_world ?? null,
    };
  } catch {
    return null;
  }
}

/**
 * The numeric id the most recent MUTATING call's response named, or `null` when
 * it named none.
 *
 * Set by `api()` above on EVERY non-GET — to `solid_id ?? id` when that is a
 * number, otherwise to `null` — and consumed (cleared) by `newestPartId()`. So
 * it answers for the most recent mutating call in THIS PROCESS, which is not
 * quite the same as "the mutation inside the current tool handler": a call site
 * written `r.solid_id ?? (await newestPartId())` short-circuits and never
 * consumes, so the value stands until the next mutating call overwrites it.
 * Every call site today runs one line after its own POST (listed on
 * `newestPartId` below), so the difference is not reachable now — it is stated
 * because it is what the code enforces, not what the call sites happen to do.
 */
let lastMutatedPartId: number | null = null;

/**
 * The part a create/modify tool just built.
 *
 * TWO MODES, in this order:
 *
 *  1. THE ID THE OP ITSELF REPORTED. Every call site is one line after a
 *     mutating POST whose response carries `solid_id` (create.ts:125/195/252/
 *     296/337/453/507, modify.ts:98/234/285/448, psketch.ts:302/356,
 *     io.ts:49), so the op has already named its own result and this returns
 *     that, consuming it.
 *
 *  2. THE MAX ID IN THE LIVE MODEL — the original behaviour, and still the
 *     answer whenever the response named no numeric part (an import that
 *     returns an `objects` array and no top-level `solid_id`, io.ts:43-49).
 *
 * WHY MODE 1 EXISTS. `GET /api/agent/parts` is served through `ActiveModel`
 * (api-server/src/handlers/agent.rs:71-82), which resolves to the ONE global
 * `state.model` for any request without an `X-Roshera-Part-Id` header
 * (api-server/src/part_mgr.rs:264, 286-312) — and this client never sends that
 * header. So concurrent MCP processes, however distinct their documents, all
 * list the SAME BRepModel: the max id is whatever solid was inserted last by
 * ANY of them. Measured on 8 concurrent live episodes (2026-08-13): four
 * reported the same `part_id` 97 and three the same 101, i.e. five of eight
 * tools named a part they had not built — and, because `perceive()` matches
 * its embedded-perception stash BY ID (see the fast path below), each of those
 * five then re-fetched the read-side `/perception` endpoint, which carries no
 * fidelity block at all. Mode 1 removes both consequences at once: the
 * reported id is the op's own, and the stash matches by construction.
 *
 * Mode 1 does NOT make concurrent sessions independent — they still share one
 * live model, so `list_parts` still sees every session's solids. It makes each
 * tool report the part IT built.
 */
export async function newestPartId(): Promise<number | null> {
  const reported = lastMutatedPartId;
  lastMutatedPartId = null;
  if (reported !== null) return reported;
  const parts = await api("GET", "/api/agent/parts");
  if (!Array.isArray(parts) || parts.length === 0) return null;
  return parts.reduce((m: number, p: any) => Math.max(m, p.id), 0);
}

/**
 * Resolve a kernel integer part_id to its public object UUID.
 *
 * The `/api/geometry/{fillet,chamfer,shell,…}` endpoints address solids by the
 * public UUID (`object` field), not the kernel SolidId the agent surface speaks
 * in (`list_parts`, `render_part`, every `/api/agent/parts/{id}` route). The
 * UUID↔SolidId map lives only in the backend's AppState and is never returned by
 * an agent route, so we recover it from the scene snapshot — every object there
 * carries both `id` (UUID) and `analytical_geometry.solid_id` (the integer id).
 * Throws a clear error when no live solid matches, so the tool fails loudly
 * instead of POSTing a bogus `object`.
 */
export async function uuidForPart(partId: number): Promise<string> {
  const snap = await api("GET", "/api/scene/snapshot");
  const objects = Array.isArray(snap?.objects) ? snap.objects : [];
  for (const o of objects) {
    if (o?.analytical_geometry?.solid_id === partId && typeof o?.id === "string") {
      return o.id;
    }
  }
  throw new Error(
    `no live solid has part_id ${partId} — mutating ops (boolean, shell, blend) ` +
      `mint a NEW id and consume their inputs, so an id from before such an op ` +
      `is dead. Use the ids from the op's own result, or list_parts for the ` +
      `current set.`,
  );
}

/** The live scene's part_id → object_uuid map, read once (one snapshot). */
async function liveUuidsByPartId(): Promise<Map<number, string>> {
  const snap = await api("GET", "/api/scene/snapshot");
  const objects = Array.isArray(snap?.objects) ? snap.objects : [];
  const out = new Map<number, string>();
  for (const o of objects) {
    const id = o?.analytical_geometry?.solid_id;
    if (typeof id === "number" && typeof o?.id === "string") out.set(id, o.id);
  }
  return out;
}

/**
 * A part named by EITHER of its two ids, resolved to its `object_uuid`.
 *
 * Every tool whose route speaks object_uuid takes the part's integer part_id
 * as well — the id every inspect/render/label tool speaks, and the one agents
 * reach for (pilot 2026-12-04, P4: `part_rename` refused a part_id at the
 * schema). Such a tool takes both, optional, and resolves here:
 *   - the uuid alone: used as given (no lookup — the route answers for it);
 *   - part_id alone: resolved through the live scene snapshot;
 *   - both: resolved, and refused if they name different parts;
 *   - neither, or a part_id that names no live solid: a typed refusal naming
 *     both forms. Never a guess.
 * `uuidParam` / `partIdParam` are the tool's own names for the two fields
 * (`object` / `part_id`, `object_a` / `part_id_a`, …), so the refusal speaks
 * the tool's vocabulary. Gating: gates.ts `BASE_REFS` reads BOTH fields, so a
 * part named by part_id meets the unsound-base gate exactly as a uuid does.
 */
export type PartRef =
  | { ok: true; object_uuid: string }
  | { ok: false; payload: Record<string, unknown> };

function bothForms(tool: string, partIdParam: string, uuidParam: string): string {
  return `${tool} names its part by ${partIdParam} (integer part_id, list_parts) or ${uuidParam} (string object_uuid)`;
}

function notLive(tool: string, partIdParam: string, uuidParam: string, dead: number[]) {
  // A live fact (ids renumber with every mutation), so no `refused` flag: the
  // refusal cache must not answer a later, valid re-issue with it.
  return {
    error_code: "part_not_live",
    reason:
      `${bothForms(tool, partIdParam, uuidParam)}; part_id ${dead.join(", ")} ` +
      `name${dead.length === 1 ? "s" : ""} no live solid.`,
    hint:
      "every mutating op (boolean, shell, blend) mints a NEW part_id and consumes its inputs. " +
      `Use the part_id or ${uuidParam} from your most recent op's result, or list_parts for the current set.`,
    details: { [partIdParam]: dead.length === 1 ? dead[0] : dead },
    retryable: false,
  };
}

export async function resolvePartRef(
  tool: string,
  uuidParam: string,
  part_id: number | undefined,
  object_uuid: string | undefined,
  partIdParam = "part_id",
): Promise<PartRef> {
  const both = bothForms(tool, partIdParam, uuidParam);
  if (part_id === undefined && object_uuid === undefined) {
    return {
      ok: false,
      payload: {
        refused: true,
        error_code: "missing_part_ref",
        reason: `${both}; neither was given.`,
        hint: `pass ${partIdParam} (as render_part / get_part take it) or ${uuidParam}; list_parts gives both.`,
        retryable: false,
      },
    };
  }
  if (part_id === undefined) return { ok: true, object_uuid: object_uuid as string };
  // A failed scene read throws ApiError: transport, never "not live".
  const resolved = (await liveUuidsByPartId()).get(part_id);
  if (resolved === undefined) {
    return { ok: false, payload: notLive(tool, partIdParam, uuidParam, [part_id]) };
  }
  if (object_uuid !== undefined && object_uuid.toLowerCase() !== resolved.toLowerCase()) {
    return {
      ok: false,
      payload: {
        refused: true,
        error_code: "part_ref_mismatch",
        reason:
          `${both}; both were given and they name different parts: ${partIdParam} ${part_id} is ` +
          `${resolved}, not ${object_uuid}.`,
        hint: "pass one of them.",
        details: { [partIdParam]: part_id, [uuidParam]: object_uuid, part_id_resolves_to: resolved },
        retryable: false,
      },
    };
  }
  return { ok: true, object_uuid: resolved };
}

/**
 * A LIST of parts named by part_ids OR object_uuids (boolean_many's tools,
 * export_part's objects), resolved in ONE scene read, before anything runs —
 * part_ids renumber after every boolean, uuids do not, so a list is resolved
 * up front and the op works on uuids from then on.
 *   - uuids alone: used as given;
 *   - part_ids alone: every one resolved, or a typed `part_not_live` naming
 *     each dead id (nothing runs);
 *   - both lists: refused typed — two lists cannot be merged without guessing
 *     an order;
 *   - neither: `undefined` (the tool decides what an absent list means —
 *     export_part: every solid; boolean_many's schema requires one).
 */
export async function resolvePartRefs(
  tool: string,
  uuidParam: string,
  partIdParam: string,
  part_ids: number[] | undefined,
  uuids: string[] | undefined,
): Promise<{ ok: true; object_uuids: string[] | undefined } | { ok: false; payload: Record<string, unknown> }> {
  const hasIds = part_ids !== undefined && part_ids.length > 0;
  const hasUuids = uuids !== undefined && uuids.length > 0;
  if (hasIds && hasUuids) {
    return {
      ok: false,
      payload: {
        refused: true,
        error_code: "part_ref_mismatch",
        reason: `${bothForms(tool, partIdParam, uuidParam)}; both lists were given — give one.`,
        hint: `pass ${partIdParam} or ${uuidParam}, not both.`,
        retryable: false,
      },
    };
  }
  if (!hasIds) return { ok: true, object_uuids: hasUuids ? uuids : undefined };
  const live = await liveUuidsByPartId();
  const dead = (part_ids as number[]).filter((id) => !live.has(id));
  if (dead.length > 0) return { ok: false, payload: notLive(tool, partIdParam, uuidParam, dead) };
  return { ok: true, object_uuids: (part_ids as number[]).map((id) => live.get(id) as string) };
}

/**
 * Enumerate EVERY edge id of a solid via the agent select-edge endpoint with the
 * widest possible query (`curve_kind:any`, `blend:any`, no extremal). For a real
 * solid (>1 edge) the kernel REFUSES to pick one and returns the full candidate
 * set as an `ambiguous` 409 — which is exactly the all-edges list we want. A
 * single-edge solid resolves directly. The blend tools use this for their
 * all-edges mode (omitted `edge_ids`).
 */
export async function allEdgeIds(partId: number): Promise<number[]> {
  // Raw fetch (the 409 body is the answer, so `api()`'s throw-on-non-2xx is
  // wrong here) — but `/api/agent/parts/{id}/select-edge` is an `ActiveModel`
  // route, so it carries the part pin like every `api()` call does. Without
  // it this one read would resolve against the legacy global model while the
  // rest of the session works in its own.
  const res = await fetch(`${BASE}/api/agent/parts/${partId}/select-edge`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...scopeHeaders() },
    body: JSON.stringify({ curve_kind: "any", blend: "any", extremal: "none" }),
  });
  const j: any = await res.json().catch(() => null);
  if (j?.resolved === true && typeof j.edge_id === "number") return [j.edge_id];
  if (Array.isArray(j?.candidates)) {
    return j.candidates.filter((e: unknown): e is number => typeof e === "number");
  }
  throw new Error(
    `could not enumerate edges for part_id ${partId}` +
      (j?.message ? `: ${j.message}` : ""),
  );
}

/**
 * STRUCTURE channel: attach the SDF occupancy X-ray (slice-stack of '#'/'.', n=16)
 * to a perception object — reveals internal cavities, wall thickness and through-
 * holes the validity verdict and a shaded render can't show. Sampled from the
 * kernel's EXACT solid, so it can't be fooled by tessellation.
 *
 * LATENCY: the X-ray is an n³ SDF sample (n=16 → 4096 exact point-in-solid
 * tests), too expensive to run after EVERY mutating op. It is therefore OFF the
 * ambient hot path — `perceive()` no longer calls it. It runs only on the
 * explicit `occupancy_view` tool, or ambiently when the operator opts in with
 * `ROSHERA_AMBIENT_PERCEPTION=xray`. Best-effort + short timeout: a slow/failed
 * X-ray just omits itself; it can never hang the op.
 */
async function addOccupancyXray(target: Record<string, any>, partId: number): Promise<void> {
  try {
    const occ = await api(
      "GET",
      `/api/agent/parts/${partId}/occupancy?n=16`,
      undefined,
      PERCEPTION_TIMEOUT_MS,
    );
    if (occ?.slices !== undefined) {
      target.occupancy_xray = occ.slices;
      target.fill_fraction = occ.fill_fraction ?? null;
    }
  } catch {
    // omit the X-ray; cert stands
  }
}

/**
 * Automatic perception — the ambient default. After any mutating op, fetch the
 * result part's FULL soundness certificate + structural facts so the agent never
 * operates blind. `/perception` now returns the full kernel certificate by
 * default (the api-server runs `certify_solid` in its bounded/coarse mode), so
 * `sound` here is the AUTHORITATIVE full verdict — brep_valid ∧ watertight ∧
 * manifold ∧ self-intersection-free ∧ construction-consistent ∧ tessellation-
 * clean ∧ mesh-quality-clean — not the shallow B-Rep-only signal. Face-count /
 * volume come from the part query. Default-ON; disable per process with
 * `ROSHERA_MCP_AUTOVERIFY=0`. Best-effort: returns `undefined` (no perception
 * block, never an error) if anything fails, so it can't break a real result.
 */
export async function perceive(partId: number | null): Promise<any> {
  lastPerceiveUnavailableReason = null;
  if (partId === null) {
    lastPerceiveUnavailableReason = "op produced no part id to certify";
    return undefined;
  }
  if (process.env.ROSHERA_MCP_AUTOVERIFY === "0") {
    lastPerceiveUnavailableReason = "ambient perception disabled (ROSHERA_MCP_AUTOVERIFY=0)";
    return undefined;
  }
  // The op's own embedded block, when it describes this part. The stash matches
  // when its id equals partId, or when the op did not report a solid_id
  // (id === null) — then this single in-flight perception is unambiguously for
  // the part just touched. Consumed either way.
  const stashed =
    lastEmbeddedPerception &&
    (lastEmbeddedPerception.id === partId || lastEmbeddedPerception.id === null)
      ? lastEmbeddedPerception
      : null;
  if (stashed) lastEmbeddedPerception = null;
  try {
    // REUSE PATH (no double certification) — ONLY when the op's response
    // carried the FULL certificate (the default; `stashed.certified`). Then the
    // `sound`/`cert` surfaced here are byte-identical to what the REST op
    // computed, and certify_solid is not re-run. A `fast: true` response
    // carried no certificate, so it is NOT reused as a verdict: control falls
    // through to the GET below, which runs the real one.
    if (stashed && stashed.certified) {
      const p = stashed.perception;
      // Backfill face_count/volume only when the embedded perception didn't
      // already carry them (the cheap O(n) verdict now does). ONE light part GET
      // (read lock, no cert), short timeout — never blocks the op.
      if (p.face_count == null || p.volume == null) {
        const part = await api(
          "GET",
          `/api/agent/parts/${partId}`,
          undefined,
          PERCEPTION_TIMEOUT_MS,
        ).catch(() => null);
        if (p.face_count == null) p.face_count = part?.topology?.face_count ?? null;
        if (p.volume == null) p.volume = part?.volume ?? null;
      }
      if (process.env.ROSHERA_AMBIENT_PERCEPTION === "xray") {
        await addOccupancyXray(p, partId);
      }
      return p;
    }
    // FALLBACK channel: GET /perception, which by DEFAULT runs the FULL
    // certificate (memoised per solid). `sound` is taken only as the response
    // states it (`statedSoundness`) — never promoted from `valid`. Short
    // timeout: a slow perception returns `undefined` with a stated reason, and
    // callers that gate on a verdict treat that as NO verdict (a halt), never
    // as a pass.
    const p = await api(
      "GET",
      `/api/agent/parts/${partId}/perception`,
      undefined,
      PERCEPTION_TIMEOUT_MS,
    );
    const part = await api(
      "GET",
      `/api/agent/parts/${partId}`,
      undefined,
      PERCEPTION_TIMEOUT_MS,
    ).catch(() => null);
    const cert = p?.cert ?? null;
    // `sound` is the verdict the response STATES; a response that states none
    // is no verdict (`null`), never the B-Rep validity flag.
    const sound = statedSoundness(p);
    const brepValid = cert?.brep_valid ?? p?.brep_valid ?? p?.valid ?? null;
    const watertight = cert?.watertight ?? p?.watertight ?? null;
    const result: Record<string, unknown> = {
      sound,
      brep_valid: brepValid,
      watertight,
      manifold: cert?.manifold ?? null,
      shells_outward: cert?.shells_outward ?? null,
      misoriented_shells: cert?.misoriented_shells ?? null,
      self_intersection_free: cert?.self_intersection_free ?? null,
      construction_consistent: cert?.construction_consistent ?? null,
      labels_consistent: cert?.labels_consistent ?? null,
      tessellation_clean: cert?.tessellation_clean ?? null,
      mesh_quality_clean: cert?.mesh_quality_clean ?? null,
      euler_characteristic: cert?.euler_characteristic ?? null,
      topology_consistent: cert?.topology_consistent ?? null,
      topology: cert?.topology ?? null,
      open_edges: p?.open_edges ?? cert?.boundary_edges ?? null,
      nonmanifold_edges: p?.nonmanifold_edges ?? cert?.nonmanifold_edges ?? null,
      dims: p?.dims ?? null,
      face_count: part?.topology?.face_count ?? null,
      volume: part?.volume ?? null,
      errors: cert?.errors ?? null,
      // Full certificate breakdown present only on the ?full path (worst-face
      // pointers — the optimisation oracle).
      cert: cert ?? undefined,
      // DOCUMENT-level durability disclosure straight off this GET /perception
      // response — present ONLY on a QUARANTINED document. The FAST PATH above
      // (reused from a mutating op's own embedded response, via
      // `perceptionFromBody`) carries the same field too: `certified_response`
      // (api-server/src/main.rs) now embeds `durability` under
      // `body.perception.durability` on a quarantined document, which
      // `perceptionFromBody`'s `r.perception?.durability` picks up.
      // When the op's own response was an UNCERTIFIED block (`fast: true`),
      // the verdict comes from this GET but the disclosures that block DID
      // carry are not dropped: `durability`/`fidelity` ride on the op's own
      // response (the read side has no fidelity producer), so they are carried
      // over verbatim when this GET did not state them itself.
      durability: p?.durability ?? stashed?.perception?.durability ?? undefined,
      // FIDELITY on the FALLBACK channel, for the same reason `durability` is
      // read on both paths: ONE perception shape, whichever fetch produced it.
      // `GET /api/agent/parts/{id}/perception` has no fidelity producer at all
      // (the block is attached ONLY to a mutating op's own response), so on
      // this channel it is the uncertified op block's, carried over above —
      // never defaulted, so an absent block stays absent.
      fidelity: p?.fidelity ?? stashed?.perception?.fidelity ?? undefined,
      // Lost-operation disclosure: only a mutating op's own response carries
      // it (reported once), so on this channel it is the op block's.
      recording_failures: stashed?.perception?.recording_failures ?? undefined,
      recording_failures_unlisted:
        stashed?.perception?.recording_failures_unlisted ?? undefined,
      verdict:
        p?.verdict ??
        (sound === true
          ? "SOUND — full kernel certificate clean"
          : sound === false
            ? "UNSOUND — see verify_part"
            : NO_VERDICT_TEXT),
    };
    // X-ray is OFF the ambient hot path (n³ SDF) — opt in with
    // ROSHERA_AMBIENT_PERCEPTION=xray, or use the explicit occupancy_view tool.
    if (process.env.ROSHERA_AMBIENT_PERCEPTION === "xray") {
      await addOccupancyXray(result, partId);
    }
    return result;
  } catch (err) {
    // #37: THE reason a caller must never see when the perception field goes
    // missing from a tool response — stash WHY so `perceptionField()` can
    // surface a typed "⚠ cert unavailable: <reason>" instead of a silent
    // omission/null. A timeout here is the common case: `PERCEPTION_TIMEOUT_MS`
    // is deliberately short (4s default) so a slow cert can never hang the op
    // that requested it, but that means sequential rapid-fire calls (e.g.
    // drill_pattern's per-hole certify loop) can occasionally miss the window.
    const msg = err instanceof Error ? err.message : String(err);
    lastPerceiveUnavailableReason = `perception fetch failed: ${msg}`;
    return undefined;
  }
}

/**
 * Sidecar set by the most recent `perceive()` call, naming WHY it returned
 * `undefined` (disabled / no part id / timeout / network error). `undefined`
 * itself is a legitimate, silent-by-convention JS value everywhere else in
 * this codebase, but the ambient-perception WIRE FIELD must never degrade to
 * a bare `null`/absent key with no explanation (#37) — every call site that
 * surfaces a perception verdict to the agent should route through
 * `perceptionField()` below rather than hand-rolling `p ? compactVerdict(p) : null`.
 */
let lastPerceiveUnavailableReason: string | null = null;

/**
 * Render a `perceive()` result as a string that is ALWAYS present and NEVER
 * a silent `null` (#37 — the ambient-perception omission bug: drill_pattern's
 * 3rd sequential call returned `"perception": null` and a sketch_extrude
 * response omitted the field entirely, both traced to a fallible `perceive()`
 * outcome being dropped on the floor instead of explained). Call this
 * immediately after `await perceive(...)` — the reason sidecar is overwritten
 * by the NEXT `perceive()` call.
 */
export function perceptionField(pv: any): string {
  if (pv) return compactVerdict(pv);
  return `⚠ cert unavailable: ${lastPerceiveUnavailableReason ?? "unknown reason"}`;
}

/**
 * Fetch a small shaded iso render as an MCP image content block — the FORM
 * channel of ambient perception. Same source `render_part` uses. Cheap (size
 * 320). Best-effort: returns `undefined` on any failure so the op's text result
 * still stands.
 */
async function ambientRender(partId: number): Promise<any | undefined> {
  try {
    const r = await api(
      "GET",
      `/api/agent/parts/${partId}/render?mode=shaded&view=iso&size=320`,
    );
    if (!r?.png_base64) return undefined;
    return { type: "image" as const, data: r.png_base64, mimeType: "image/png" };
  } catch {
    return undefined;
  }
}

/**
 * Project a full perception object onto ONE honest line — the TOKEN-DIET form
 * of ambient verification. The verdict is never dropped and never softened:
 * a sound part lists exactly the dimensions that were verified true; an
 * unsound part names every failed dimension loudly and points at verify_part
 * (full certificate + diagnostic render). Dimensions the hot path did not
 * compute (`null`) are reported as unverified, never fabricated.
 */
export function compactVerdict(p: any): string {
  const lines = [compactVerdictLine(p), partGraphLine(p?.part_graph), changesLine(p?.changes)];
  return lines.filter((l): l is string => typeof l === "string" && l.length > 0).join("\n");
}

/**
 * The part graph's one line: "part graph: 3/7 verified · T4 Bolt hole
 * deviates: diameter 8.2 vs 8 · next: T5, T6". Absent block → no line.
 */
export function partGraphLine(g: any): string | undefined {
  if (!g || typeof g !== "object" || !g.progress) return undefined;
  const parts = [`part graph: ${g.progress.verified ?? 0}/${g.progress.total ?? 0} verified`];
  if (typeof g.alert === "string" && g.alert.length > 0) parts.push(`⚠ ${g.alert}`);
  if (Array.isArray(g.unplanned) && g.unplanned.length > 0 && !g.alert) {
    parts.push(`unplanned: ${g.unplanned.join("; ")}`);
  }
  if (Array.isArray(g.todo) && g.todo.length > 0) parts.push(`to do: ${g.todo.join("; ")}`);
  if (Array.isArray(g.ready) && g.ready.length > 0) parts.push(`next: ${g.ready.join(", ")}`);
  if (g.complete === true) parts.push("complete ✓");
  return parts.join(" · ");
}

/** Persistent ids shown on the changed line before the rest are counted. */
const CHANGED_IDS_SHOWN = 6;

/**
 * What the call changed, from the backend's change ledger, in one bounded
 * line: counts per kind, then at most six persistent ids and "+n more".
 * `baseline: false` is the model's first report, said as such -- never "no
 * change". No `changes` key → no line.
 */
export function changesLine(c: any): string | undefined {
  if (!c || typeof c !== "object") return undefined;
  if (c.baseline === false) return "changed: first report, nothing to compare";
  const n = (k: string) => (Array.isArray(c[k]) ? c[k].length : 0);
  const word = (count: number, one: string) => `${count} ${count === 1 ? one : `${one}s`}`;
  const counts = [
    `+${word(n("faces_created"), "face")}`,
    `~${word(n("faces_modified"), "face")}`,
    `−${word(n("faces_deleted"), "face")}`,
    `+${word(n("solids_created"), "solid")}`,
    `~${word(n("solids_modified"), "solid")}`,
    `−${word(n("solids_deleted"), "solid")}`,
  ];
  const ids: string[] = [];
  for (const k of ["faces_created", "faces_modified", "solids_created", "solids_modified"]) {
    for (const x of Array.isArray(c[k]) ? c[k] : []) {
      if (typeof x?.pid === "string") ids.push(x.pid);
    }
  }
  const shown = ids.slice(0, CHANGED_IDS_SHOWN);
  const more = ids.length > shown.length ? ` +${ids.length - shown.length} more` : "";
  const idText = shown.length ? ` · ${shown.join(", ")}${more}` : "";
  return `changed: ${counts.join(", ")}${idText}`;
}

function compactVerdictLine(p: any): string {
  // Kick off a lazy unit fetch (no await — best-effort, won't affect this call
  // but primes the cache for the NEXT verdict so it converges quickly).
  void fetchDocumentUnitOnce();

  const DIMS: [string, string][] = [
    ["brep_valid", "brep"],
    ["watertight", "watertight"],
    ["manifold", "manifold"],
    ["shells_outward", "shells-outward"],
    ["self_intersection_free", "no-self-intersect"],
    ["tessellation_clean", "tess"],
    ["mesh_quality_clean", "mesh-quality"],
  ];
  const failed = DIMS.filter(([k]) => p?.[k] === false).map(([, n]) => n);
  const unverified = DIMS.filter(([k]) => p?.[k] == null).map(([, n]) => n);
  const facts: string[] = [];
  if (p?.euler_characteristic != null) facts.push(`χ=${p.euler_characteristic}`);
  if (typeof p?.volume === "number") facts.push(formatVolume(p.volume));
  if (p?.face_count != null) facts.push(`${p.face_count} faces`);
  if (p?.open_edges) facts.push(`⚠ ${p.open_edges} open edges`);
  if (p?.nonmanifold_edges) facts.push(`⚠ ${p.nonmanifold_edges} non-manifold edges`);
  if (p?.eyes_consistent === "inconsistent") failed.push("eyes-consistent");
  // B-Rep and mesh Betti numbers disagree (a filled hole, a lost void).
  if (p?.topology_consistent === "inconsistent") failed.push("topology");
  const tail = facts.length ? ` | ${facts.join(" | ")}` : "";
  // DOCUMENT-level context, prefixed loudly and BESIDE the part verdict below
  // — never softens or replaces it. Present only when the fetch this verdict
  // was built from carried a `durability` field (a QUARANTINED document: a
  // slice of this document's recorded history could not be replayed and was
  // refused, not silently served). See `p.durability` for the full state
  // (first_break_kind/reason/events_served/events_total).
  // Operations recorded on this server that were then lost (reported once,
  // on this response) — same loud, beside-the-verdict placement. The
  // backend's list is server-wide, so they may be ANOTHER client's (the
  // human's viewport, another agent): the note never presumes they were
  // this agent's own; each entry's author/channel says whose they were.
  const lostCount =
    (Array.isArray(p?.recording_failures) ? p.recording_failures.length : 0) +
    (typeof p?.recording_failures_unlisted === "number" ? p.recording_failures_unlisted : 0);
  const recordingNote =
    lostCount > 0
      ? `⚠ ${lostCount} OPERATION(S) NOT RECORDED on this server, possibly by another client — check p.recording_failures[].author/channel and re-issue only your own | `
      : "";
  const durabilityNote =
    recordingNote +
    (p?.durability
      ? `⚠ DOCUMENT QUARANTINED (${p.durability.reason ?? "history incomplete — see p.durability"}) | `
      : "");
  const fidelityNote = fidelityPrefix(p?.fidelity);
  // NO verdict is neither SOUND nor UNSOUND: a perception that states no
  // `sound` (the certificate did not run) says so, naming any conjunct that
  // was checked and FAILED — an invalid B-Rep still reads as a failure.
  if (p?.sound == null && failed.length === 0) {
    return `${durabilityNote}${fidelityNote}NO VERDICT — certificate not run for this result (verify_part to certify)${tail}`;
  }
  if (p?.sound === true && failed.length === 0) {
    const verified = DIMS.filter(([k]) => p?.[k] === true).map(([, n]) => n);
    const suffix = unverified.length
      ? ` (unverified: ${unverified.join(",")} — verify_part to certify)`
      : "";
    return `${durabilityNote}${fidelityNote}SOUND ✓ ${verified.join("·")}${suffix}${tail}`;
  }
  const why = failed.length ? failed.join(", ") : "cheap verdict false";
  return `${durabilityNote}${fidelityNote}UNSOUND ✗ failed: ${why}${tail} — run verify_part for the full certificate + diagnostic render`;
}

/**
 * The fidelity half of the one-line verdict — "is the geometry you asked for
 * the geometry you got?" — prefixed BESIDE the soundness verdict for the same
 * reason `durability` is, and never in place of it: the kernel states plainly
 * that the two are independent verdicts (main.rs:1304-1311), so a fidelity miss
 * does not make a solid unsound and a sound solid is not thereby the shape that
 * was requested.
 *
 * Until this existed, only `ROSHERA_AMBIENT_PERCEPTION=cert`/`full` sessions —
 * which get the whole perception object — could see fidelity at all. The
 * DEFAULT (`compact`) mode showed `SOUND ✓` over a block whose `fidelity_ok`
 * was false, which is the loft-shipped-9.97%-short silent pass surviving on the
 * surface ordinary agent sessions actually read.
 *
 * Three cases, mirroring exactly what the block can say and nothing more:
 *
 *  - `fidelity_ok === false` — a measured deviation exceeded the tolerance
 *    (`FidelityReport::fidelity_ok`, geometry-engine/src/queries/fidelity.rs:
 *    202-211). Loud, and it NAMES the quantity and the size of the miss from
 *    `worst`, because "fidelity failed" without a number cannot be acted on.
 *  - `fidelity_ok === true` — every measured quantity is inside the band. Said
 *    out loud rather than left as silence, so a reader can tell "measured and
 *    fine" from "not measured at all".
 *  - the key is ABSENT — the kernel omits it deliberately when NOTHING was
 *    measured (main.rs:1276-1279), and a green tick there would be exactly the
 *    unmeasured pass this whole block exists to end. So neither ✓ nor ✗ is
 *    claimed: the line says unmeasured and points at `gaps`, which carries the
 *    kernel's own reason.
 *
 * A perception with NO fidelity block at all is silent — an op with nothing
 * measurable attaches nothing (main.rs:1330-1332), and inventing a note for it
 * would be a statement the kernel never made.
 */
function fidelityPrefix(f: any): string {
  if (!f || typeof f !== "object") return "";
  const op = typeof f.op === "string" ? f.op : "op";
  if (f.fidelity_ok === false) {
    // `fidelity_ok` is `Some(_)` only when at least one quantity was measured,
    // and `worst()` returns one whenever any was (fidelity.rs:183-211), so the
    // pointer is present here in practice. The fallback still states the
    // shortfall rather than inventing numbers for it.
    const w = f.worst;
    const detail =
      w && typeof w === "object"
        ? `${w.name} ${formatDeviation(w.signed_relative_deviation)} ` +
          `(requested ${w.requested}, measured ${w.measured})`
        : "see p.fidelity.quantities for the measurement";
    return `⚠ FIDELITY ✗ ${op}: ${detail} | `;
  }
  if (f.fidelity_ok === true) {
    const w = f.worst;
    const worstNote =
      w && typeof w === "object"
        ? ` (worst ${w.name} ${formatDeviation(w.signed_relative_deviation)})`
        : "";
    return `fidelity ✓ ${op}${worstNote} | `;
  }
  const gapCount = Array.isArray(f.gaps) ? f.gaps.length : 0;
  return (
    `fidelity — ${op}: NOT MEASURED, no verdict either way ` +
    `(${gapCount} stated gap${gapCount === 1 ? "" : "s"} — see p.fidelity.gaps) | `
  );
}

/**
 * A signed relative deviation as a percentage, keeping the SIGN (which is the
 * diagnosis: smaller-than-requested and larger-than-requested are different
 * defects) and enough precision that a near-exact primitive does not print as
 * a flat `0.00%`. Non-numeric input yields a stated absence, never a `0`.
 */
function formatDeviation(v: unknown): string {
  if (typeof v !== "number" || !Number.isFinite(v)) return "deviation unreadable";
  const pct = v * 100;
  if (pct === 0) return "0%";
  const magnitude = Math.abs(pct);
  const text = magnitude >= 0.01 ? pct.toFixed(2) : pct.toExponential(2);
  return `${pct > 0 ? "+" : ""}${text}%`;
}

/**
 * The timeline step a modelling route answered (`sequence`, api-server
 * `recorded_step.rs`: the step the request recorded, read from the timeline,
 * never guessed), as a field to spread into a tool's result -- or nothing when
 * the server sent none. Every operation tool builds its own result, so each
 * copies it through this; the Blackboard row reads it from the result
 * (`step_rows.ts`) to show the part at that step (round R, 2026-12-22).
 */
export function stepOf(r: unknown): { sequence?: number } {
  const s = (r as { sequence?: unknown } | null | undefined)?.sequence;
  return typeof s === "number" && Number.isInteger(s) && s >= 0 ? { sequence: s } : {};
}

/**
 * `ok()` plus AMBIENT PERCEPTION for the resulting part — every mutating op
 * carries its verdict with no extra tool call. Modes via
 * `ROSHERA_AMBIENT_PERCEPTION`:
 *  - `compact` (DEFAULT — the token diet): ONE honest verdict line
 *    (sound/unsound + verified/failed dimensions + χ/volume/faces). No image,
 *    no cert JSON. Depth on demand: verify_part (full certificate +
 *    diagnostic), render_part (form), ground_truth (provenance).
 *  - `full`: the legacy firehose — full perception object as text PLUS a
 *    shaded render image on every op.
 *  - `cert`: full perception object, no image.
 *  - `xray` (composes with the above fetch): adds the occupancy slice-stack.
 * `ROSHERA_MCP_AUTOVERIFY=0` is the master off switch, but even then the
 * `perception` field is present (a typed "disabled" string, never a missing
 * key) — #37: the field is ALWAYS in the response, degradation is always
 * explained, never silent.
 */
export async function okp(data: Record<string, unknown>, partId: number | null) {
  const perception = await perceive(partId);
  const mode = process.env.ROSHERA_AMBIENT_PERCEPTION ?? "compact";
  if (perception === undefined) {
    // #37: `perceive()` always records WHY before returning undefined
    // (disabled / no part id / timeout / network error) — surface that
    // reason instead of dropping the `perception` key from the response.
    return ok({ ...data, perception: perceptionField(perception) });
  }
  if (mode === "compact" || mode === "") {
    // The token-diet default: one verdict line, no image, no cert JSON.
    return ok({ ...data, perception: compactVerdict(perception) });
  }
  // Legacy verbose modes keep their full behaviour: full/xray = perception
  // object + shaded render; cert = perception object only.
  const base = ok({ ...data, perception });
  if (partId === null || mode === "cert") {
    return base;
  }
  const image = await ambientRender(partId);
  if (image) base.content.push(image);
  return base;
}

// ─── Image freshness / turn-count expiry (2026-08-01) ──────────────────
//
// WHY THIS EXISTS: the live provider (goose's `claude-code`) spawns one
// persistent `claude` CLI per session and sets `manages_own_context=true` —
// the CLI keeps its OWN internal conversation state across turns; goose never
// resends it (confirmed in providers/claude_code.rs: `last_user_content_blocks`
// forwards only the latest user turn, and even there it strips images out of
// tool-response content, extracting Text blocks only). The CLI itself talks to
// this MCP server directly (`--mcp-config`/`--strict-mcp-config`), so every
// tool result — including every image — lands straight in the CLI's own
// history. The CLI has no exposed retention/compaction flag (`claude --help`
// audited clean). Once an image is sent, THIS PROCESS CANNOT UN-SEND IT — the
// only lever available anywhere in the stack is deciding whether the NEXT call
// attaches pixels at all. That is what this section does.
//
// POLICY: a view's pixels count as "the live image" for IMAGE_TTL_TURNS turns
// (a turn = one tool-call dispatch, ticked by ToolTable for every call on
// every path — direct, invoke(), cad_program()) UNLESS a mutation that could
// change those pixels happens first, which invalidates immediately regardless
// of the TTL. Either trigger (mutation or TTL) causes the NEXT call for that
// view to mint a REAL fresh image — expiry only ever produces MORE pixels,
// never fewer, so a genuine look is never blocked. Within the window, with no
// mutation, a repeat call is a no-op for pixels (an identical image is already
// sitting in the CLI's context) but the TEXT VERDICT is always recomputed
// fresh from the backend and always included — only pixels are ever withheld,
// never the verdict — and the response says so explicitly (never silence),
// naming the turn the standing image was taken and when it refreshes.
//
// ONE PLACE the number lives: ROSHERA_MCP_IMAGE_TTL_TURNS env var, default 3.
export const IMAGE_TTL_TURNS = (() => {
  const raw = process.env.ROSHERA_MCP_IMAGE_TTL_TURNS;
  const n = raw !== undefined ? Number(raw) : NaN;
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 3;
})();

let turnCounter = 0;

/** Advance the session's turn counter by one tool-call dispatch. Called once
 *  per handler invocation by ToolTable (registry.ts) — the single choke point
 *  every call path (direct mount, invoke(), cad_program()) runs through. */
export function nextTurn(): number {
  turnCounter += 1;
  return turnCounter;
}

/** Turn a given kernel part id was last touched by a mutating call. */
const mutatedAtByPart = new Map<number, number>();
/** Turn ANY mutating call last touched ANY part — scene_view's cache key,
 *  since a composite of the whole scene has no single part to watch. */
let lastGlobalMutationTurn = 0;

/** Record that `partId` was just mutated — invalidates its cached image. */
export function recordPartMutation(partId: number): void {
  mutatedAtByPart.set(partId, turnCounter);
}
/** Record that some mutating call happened — invalidates scene_view's cache. */
export function recordGlobalMutation(): void {
  lastGlobalMutationTurn = turnCounter;
}
/** The invalidation watermark for a specific part's cached image. */
export function lastPartMutationTurn(partId: number): number {
  return mutatedAtByPart.get(partId) ?? 0;
}
/** The invalidation watermark for the whole-scene cached image. */
export function lastGlobalMutationTurnValue(): number {
  return lastGlobalMutationTurn;
}

interface ImageCacheEntry {
  /** Turn real pixels were last sent for this key. */
  turn: number;
  /** The mutation watermark in force at send time. */
  watermark: number;
  /** Short description of what was shown, echoed in the expiry note. */
  note: string;
}
const imageCache = new Map<string, ImageCacheEntry>();

/**
 * Decide whether a call to an image-returning tool should attach real pixels.
 * `key` names the logical view (tool+part+params); `mutationWatermark` is the
 * CURRENT invalidation watermark for that view's scope (a specific part via
 * `lastPartMutationTurn`, or the whole scene via `lastGlobalMutationTurnValue`).
 */
export function imageFreshness(
  key: string,
  mutationWatermark: number,
): { send: true } | { send: false; note: string } {
  const prev = imageCache.get(key);
  if (!prev) return { send: true };
  const mutatedSince = mutationWatermark > prev.watermark;
  const ttlElapsed = turnCounter - prev.turn >= IMAGE_TTL_TURNS;
  if (mutatedSince || ttlElapsed) return { send: true };
  return {
    send: false,
    note:
      `a view was taken at turn ${prev.turn} (${prev.note}) and nothing has ` +
      `changed since — pixels withheld, not resent (still identical, already ` +
      `in context); refreshes automatically on the next mutation or by turn ` +
      `${prev.turn + IMAGE_TTL_TURNS}. Verdict below is freshly computed, not cached.`,
  };
}

/** Record that real pixels were just sent for `key`. */
export function recordImageSent(
  key: string,
  mutationWatermark: number,
  note: string,
): void {
  imageCache.set(key, { turn: turnCounter, watermark: mutationWatermark, note });
}

// ─── Geometry / plane helpers ──────────────────────────────────────────

export const PlaneSchema = z
  .union([
    z.enum(["xy", "xz", "yz"]),
    z.object({
      origin: z.array(z.number()).length(3).describe("plane origin [x,y,z] mm"),
      u_axis: z.array(z.number()).length(3).describe("plane in-plane x axis [x,y,z]"),
      v_axis: z.array(z.number()).length(3).describe("plane in-plane y axis [x,y,z]"),
    }),
  ])
  .describe("'xy' | 'xz' | 'yz' or {origin, u_axis, v_axis} (e.g. from plane_from_face)");

/** Standard plane name or custom {origin,u_axis,v_axis} → {o,u,v} basis. */
export function resolvePlane(plane: any): { o: number[]; u: number[]; v: number[] } {
  const std: Record<string, { o: number[]; u: number[]; v: number[] }> = {
    xy: { o: [0, 0, 0], u: [1, 0, 0], v: [0, 1, 0] },
    xz: { o: [0, 0, 0], u: [1, 0, 0], v: [0, 0, 1] },
    yz: { o: [0, 0, 0], u: [0, 1, 0], v: [0, 0, 1] },
  };
  return typeof plane === "string"
    ? std[plane]
    : { o: plane.origin, u: plane.u_axis, v: plane.v_axis };
}

export const cross3 = (a: number[], b: number[]) => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];

export const unit3 = (a: number[]) => {
  const m = Math.hypot(a[0], a[1], a[2]);
  return [a[0] / m, a[1] / m, a[2] / m];
};

// ─── File-save helpers (export / drawing fetch) ─────────────────────────

/** Save raw bytes fetched from a backend path to an absolute file on disk. */
export async function saveBinary(urlPath: string, savePath: string): Promise<number> {
  const res = await fetch(`${BASE}${urlPath}`, { headers: scopeHeaders() });
  if (!res.ok) {
    throw new Error(`GET ${urlPath} → ${res.status}`);
  }
  const buf = Buffer.from(await res.arrayBuffer());
  const { writeFile, mkdir } = await import("node:fs/promises");
  const { dirname } = await import("node:path");
  await mkdir(dirname(savePath), { recursive: true });
  await writeFile(savePath, buf);
  return buf.length;
}

/** Default save directory: ~/Desktop (falls back to the home dir). */
export async function defaultSaveDir(): Promise<string> {
  const { homedir } = await import("node:os");
  const { join } = await import("node:path");
  return join(homedir(), "Desktop");
}
