/**
 * BACKEND BLACKBOARD ADAPTER
 * ==========================
 * Wires the Blackboard store to the backend's one document notebook
 * (`/api/blackboard*`) instead of `localStorage`, WITHOUT touching any store
 * reducer — the store talks to persistence only through
 * `BlackboardPersistenceAdapter { load, save }`, and `setBlackboardAdapter`
 * swaps the concrete adapter at that seam.
 *
 * The backend is the source of truth:
 *   - On install we GET the snapshot and hydrate the store, so a reload (and
 *     any other client) sees the same document.
 *   - A short poll re-fetches the snapshot so an agent-written line (added
 *     over MCP / REST) appears live in this client. WS broadcast is the
 *     eventual upgrade; a poll is the accepted v1 (the WS frame surface is
 *     geometry-shaped and heavy to extend for this).
 *
 * # How `save` maps to REST
 *
 * `save(snapshot)` receives the full document after every reducer. The store
 * is event-sourced: `events` is append-only except `clearBoard`, which empties
 * both arrays. So we diff the incoming snapshot against the last one WE
 * applied and translate the single delta into one REST call:
 *   - one new `add`    event → POST   /api/blackboard/entries
 *   - one new `edit`   event → PATCH  /api/blackboard/entries/{id}
 *   - one new `delete` event → DELETE /api/blackboard/entries/{id}
 *   - events shrank to empty → POST   /api/blackboard/clear
 * The frontend allocates its own line ids; the backend keeps the client's id
 * verbatim on add, so subsequent edit/delete address the same row on both
 * sides. Polled snapshots are reconciled by id, so ids stay consistent. None
 * of these REST calls send a `scope`/`part_id` — the backend resolves an
 * un-scoped request to the Document notebook, which is the only notebook
 * this client ever addresses (see `stores/blackboard-store.ts`'s "one
 * notebook per document" doc). A GET still comes back as the UNION of the
 * Document notebook and any legacy per-part notebooks
 * (`BlackboardManager::document_snapshot`), so nothing written before that
 * decision goes missing here.
 *
 * # Failure handling
 *
 * `save` is fire-and-forget by contract and never throws into a reducer.
 * A failed backend write is NOT dropped: it stays in an outbox, retried on
 * the next save and on every poll tick, and the poll's reconciliation
 * re-applies pending writes (and the currently-streaming line) on top of the
 * server snapshot so a repaint can never erase a line the backend hasn't
 * confirmed yet. localStorage additionally mirrors every snapshot; if the
 * backend is unreachable at install time, hydration is skipped and the
 * store keeps its `localStorage`-seeded state, so the panel still works
 * offline.
 */

import {
  type BlackboardSnapshot,
  type BlackboardEvent,
  type BlackboardPersistenceAdapter,
  type BlackboardLine,
  isLegacySeedSnapshot,
  setBlackboardAdapter,
  useBlackboardStore,
} from '@/stores/blackboard-store'
import { isTransient, newEvents, retryDelayMs, withEventIds } from '@/lib/blackboard-delta'

const API_BASE = `${import.meta.env.VITE_API_URL || ''}/api`
const STORAGE_KEY = 'roshera.blackboard.v1.document'

/** Default poll interval (ms) for picking up agent-written lines. */
const POLL_INTERVAL_MS = 2500

// ─── localStorage fallback (same key/shape as the store's own) ──────

function loadLocal(): BlackboardSnapshot | null {
  if (typeof window === 'undefined') return null
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<BlackboardSnapshot>
    if (!Array.isArray(parsed.lines) || !Array.isArray(parsed.events)) return null
    const snapshot = { lines: parsed.lines, events: withEventIds(parsed.events) }
    // An untouched copy of the retired demo notebook is not user content.
    if (isLegacySeedSnapshot(snapshot)) return null
    return snapshot
  } catch {
    return null
  }
}

function saveLocal(snapshot: BlackboardSnapshot): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(snapshot))
  } catch {
    /* quota / private-mode — non-fatal */
  }
}

// ─── REST helpers ────────────────────────────────────────────────────

async function fetchSnapshot(): Promise<BlackboardSnapshot | null> {
  try {
    const res = await fetch(`${API_BASE}/blackboard`)
    if (!res.ok) return null
    const snap = (await res.json()) as Partial<BlackboardSnapshot>
    if (!Array.isArray(snap.lines) || !Array.isArray(snap.events)) return null
    // A server older than event ids sends none; give them the stable ones.
    return { lines: snap.lines, events: withEventIds(snap.events) }
  } catch {
    return null
  }
}

/** Authorship now survives the round-trip: `api-server/src/blackboard.rs`'s
 *  `LineAuthor` carries `System` alongside `User`/`Agent`, so the board no
 *  longer records its own bookkeeping ("Created …" echoes, sync failures,
 *  toolbar feedback) as something the agent said. It previously downgraded
 *  `system` to `agent` on the way out, because the wire had no third value
 *  and a 422 would make the line vanish silently — a fetch only rejects on
 *  network failure, so `postEntry` "succeeded" while nothing landed, and
 *  the next poll's `applyRemoteSnapshot` repainted from a backend that had
 *  never seen it. The line survived; the truth about who wrote it did not.
 *
 *  ⚠ This requires the rebuilt backend. Against a binary predating the
 *  `System` variant every system line 422s and disappears exactly as
 *  described above, so the server must be restarted before the app is
 *  reloaded — not after. */
function wireAuthor(author: BlackboardLine['author']): 'user' | 'agent' | 'system' {
  return author
}

/** A write the server did not take: its status (0 = no answer) and the
 *  server's Retry-After, so the outbox can tell a failure that can pass from
 *  a definite answer (lib/blackboard-delta.ts `isTransient`). */
class WriteFailure extends Error {
  readonly status: number
  readonly retryAfter: string | null
  constructor(what: string, status: number, retryAfter: string | null) {
    super(`${what} failed: ${status || 'no answer'}`)
    this.status = status
    this.retryAfter = retryAfter
  }
}

async function send(what: string, url: string, init: RequestInit): Promise<void> {
  let res: Response
  try {
    res = await fetch(url, init)
  } catch {
    throw new WriteFailure(what, 0, null)
  }
  if (!res.ok) throw new WriteFailure(what, res.status, res.headers.get('Retry-After'))
}

async function postEntry(line: BlackboardLine, eventId: string): Promise<void> {
  // The frontend owns line ids; the backend keeps `id` verbatim so edit /
  // delete address the same row. No scope is sent — every write lands in
  // the Document notebook.
  // Each write names its event: the server keeps the id verbatim and logs a
  // resend of it once, so a retry can never log twice.
  await send('POST /blackboard/entries', `${API_BASE}/blackboard/entries`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      id: line.id,
      text: line.text,
      author: wireAuthor(line.author),
      eventId,
    }),
  })
}

async function patchEntry(id: string, text: string, eventId: string): Promise<void> {
  await send(`PATCH /blackboard/entries/${id}`, `${API_BASE}/blackboard/entries/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ text, eventId }),
  })
}

async function deleteEntry(id: string, eventId: string): Promise<void> {
  await send(
    `DELETE /blackboard/entries/${id}`,
    `${API_BASE}/blackboard/entries/${encodeURIComponent(id)}?eventId=${encodeURIComponent(eventId)}`,
    { method: 'DELETE' },
  )
}

async function clearBackend(): Promise<void> {
  await send('POST /blackboard/clear', `${API_BASE}/blackboard/clear`, { method: 'POST' })
}

// ─── Delta detection ─────────────────────────────────────────────────

/**
 * Last snapshot we either fetched from or wrote to the backend. `save` diffs
 * against it; polling replaces it. Module-scoped so the adapter is a stable
 * singleton across reducer calls.
 */
let lastApplied: BlackboardSnapshot = { lines: [], events: [] }

/** Suppress re-persisting a backend-sourced state we just pushed into the store. */
let applyingRemote = false

function findLine(snapshot: BlackboardSnapshot, id: string): BlackboardLine | undefined {
  return snapshot.lines.find((l) => l.id === id)
}

// ─── Pending-write outbox ────────────────────────────────────────────
//
// A backend write can fail transiently — verified live 2026-08-02: with
// several tabs open, the POST persisting the agent's line 429'd on the
// shared rate budget. The old code swallowed that (localStorage only) while
// STILL advancing the baseline, so the write was never retried — and the
// next poll repainted the store from a backend that had never seen the
// line. The agent's reply vanished from the board without a trace: a
// completed turn erased by its own persistence layer.
//
// Every failed (or not-yet-attempted) write now lands in a FIFO outbox,
// flushed in order on the next save and on every poll tick (a bounded retry
// cadence, never a loop), and `applyRemoteSnapshot` re-applies whatever is
// still pending on top of the server snapshot instead of letting the
// repaint clobber it. Nothing is dropped; nothing needs a reload.

type PendingOp =
  | { kind: 'add'; eventId: string; lineId: string; line: BlackboardLine }
  | { kind: 'edit'; eventId: string; lineId: string; after: string }
  | { kind: 'delete'; eventId: string; lineId: string }
  | { kind: 'clear' }

const outbox: PendingOp[] = []

async function sendOp(op: PendingOp): Promise<void> {
  switch (op.kind) {
    case 'add': {
      // Prefer the freshest local text — the line may have streamed or been
      // edited since the failed attempt captured it.
      const current = useBlackboardStore.getState().lines.find((l) => l.id === op.lineId)
      await postEntry(current ?? op.line, op.eventId)
      break
    }
    case 'edit':
      await patchEntry(op.lineId, op.after, op.eventId)
      break
    case 'delete':
      await deleteEntry(op.lineId, op.eventId)
      break
    case 'clear':
      await clearBackend()
      break
  }
}

/** One in-flight flush — a poll tick and a save arriving together share it
 *  rather than double-sending the head op. */
let flushInFlight: Promise<void> | null = null

/** Failures in a row, and when the next try may go out. A failed write is
 *  retried only when its failure can pass, and then after a pause that
 *  grows (or the server's Retry-After): retrying a rate-limited write on
 *  every save kept the server's budget at zero (2026-12-12). */
let failures = 0
let retryAt = 0

/** Flush queued ops in FIFO order, stopping at the first failure. The
 *  remainder stays queued for the next save or poll tick — retry cadence is
 *  bounded by those triggers, never a spin loop. */
function flushOutbox(force = false): Promise<void> {
  if (flushInFlight) return flushInFlight
  if (!force && Date.now() < retryAt) return Promise.resolve()
  const run = (async () => {
    while (outbox.length > 0) {
      try {
        await sendOp(outbox[0])
        failures = 0
        retryAt = 0
      } catch (err) {
        const status = err instanceof WriteFailure ? err.status : 0
        if (isTransient(status)) {
          failures += 1
          retryAt = Date.now() + retryDelayMs(failures, err instanceof WriteFailure ? err.retryAfter : null)
          return
        }
        // A definite answer (the line is gone, the request is refused):
        // retrying cannot change it, and holding it at the head would stop
        // every write queued behind it.
        console.warn('blackboard: a write the server refused was dropped:', err)
      }
      outbox.shift()
    }
  })().finally(() => {
    flushInFlight = null
  })
  flushInFlight = run
  return run
}

/**
 * Translate the delta between the last-applied baseline and `next` into
 * REST ops, enqueue them, and flush. A failure leaves the tail queued (see
 * the outbox doc above) — it is never silently dropped, and the caller's
 * localStorage mirror (written in `save`) still guarantees the session
 * survives offline.
 */
async function persistDelta(next: BlackboardSnapshot): Promise<void> {
  const prev = lastApplied
  // clearBoard resets events to empty (and lines to empty).
  if (next.events.length === 0 && prev.events.length > 0) {
    // A clear supersedes every queued write.
    outbox.length = 0
    outbox.push({ kind: 'clear' })
  } else {
    // Append-only log: any new event sits at the tail. We only ever apply one
    // reducer between saves, so a single new event is the common case; if the
    // log advanced by more than one (e.g. a streamed sequence), replay the tail.
    // An event is new when the baseline does not hold its id -- whatever
    // the two logs' lengths (a position diff sent a whole cached notebook of
    // another document into the active one, 2026-12-12).
    const fresh: BlackboardEvent[] = newEvents(prev.events, next.events)
    if (fresh.length === 0 && outbox.length === 0) {
      // No log change (e.g. `setLineText` streaming chunk, which does not
      // log) and nothing pending — nothing to send.
      return
    }
    for (const ev of fresh) {
      switch (ev.kind) {
        case 'add': {
          const line = findLine(next, ev.lineId)
          if (line) outbox.push({ kind: 'add', eventId: ev.id, lineId: ev.lineId, line })
          break
        }
        case 'edit':
          outbox.push({ kind: 'edit', eventId: ev.id, lineId: ev.lineId, after: ev.after })
          break
        case 'delete':
          outbox.push({ kind: 'delete', eventId: ev.id, lineId: ev.lineId })
          break
      }
    }
  }
  await flushOutbox()
}

// ─── The adapter ─────────────────────────────────────────────────────

/**
 * Backend-backed persistence adapter. `load()` is synchronous (the store
 * calls it once at init), so it returns the localStorage cache for an
 * instant first paint; the authoritative backend snapshot arrives via async
 * hydration in `installBackendBlackboard`.
 *
 * Serialized so two reducers firing back-to-back can't race: both would
 * otherwise read the same baseline (only updated in a `.finally`), diffing
 * — and sending — the earlier event tail twice. Chaining guarantees each
 * run sees the baseline its predecessor set.
 */
let persistChain: Promise<void> = Promise.resolve()

export const backendBlackboardAdapter: BlackboardPersistenceAdapter = {
  load() {
    return loadLocal()
  },
  save(snapshot) {
    // Always keep the localStorage mirror fresh (offline fallback) ...
    saveLocal(snapshot)
    // ... and skip the backend round-trip when WE are the ones writing the
    // store from a backend snapshot (hydrate / poll), which would echo every
    // line straight back to the server.
    if (applyingRemote) {
      lastApplied = snapshot
      return
    }
    persistChain = persistChain
      .then(() => persistDelta(snapshot))
      .catch(() => undefined)
      .then(() => {
        lastApplied = snapshot
      })
  },
}

// ─── Store hydration from a backend snapshot ────────────────────────

/**
 * Re-apply everything the backend has not confirmed yet on top of a server
 * snapshot: queued outbox writes, plus the line currently streaming (its
 * text lives only in the local store until the turn's final edit). Without
 * this, a poll landing while a write is pending — or mid-turn — repainted
 * the board from a backend that hadn't seen the newest lines and they
 * simply vanished (observed live 2026-08-02, agent reply erased).
 */
function mergeUnconfirmedLocal(snapshot: BlackboardSnapshot): BlackboardSnapshot {
  const state = useBlackboardStore.getState()
  const streamingId = state.streamingLineId
  if (outbox.length === 0 && !streamingId) return snapshot

  let lines = [...snapshot.lines]
  for (const op of outbox) {
    switch (op.kind) {
      case 'add':
        if (!lines.some((l) => l.id === op.lineId)) {
          const local = state.lines.find((l) => l.id === op.lineId)
          lines.push(local ?? op.line)
        }
        break
      case 'edit':
        lines = lines.map((l) => (l.id === op.lineId ? { ...l, text: op.after } : l))
        break
      case 'delete':
        lines = lines.filter((l) => l.id !== op.lineId)
        break
      case 'clear':
        lines = []
        break
    }
  }
  if (streamingId) {
    const local = state.lines.find((l) => l.id === streamingId)
    if (local) {
      lines = lines.some((l) => l.id === streamingId)
        ? lines.map((l) => (l.id === streamingId ? local : l))
        : [...lines, local]
    }
  }
  return { lines, events: snapshot.events }
}

function applyRemoteSnapshot(snapshot: BlackboardSnapshot): void {
  const prev = lastApplied
  const same =
    snapshot.events.length === prev.events.length &&
    snapshot.lines.length === prev.lines.length &&
    snapshot.lines.every((l, i) => {
      const p = prev.lines[i]
      return p && p.id === l.id && p.text === l.text
    })
  if (same) return

  const merged = mergeUnconfirmedLocal(snapshot)
  applyingRemote = true
  try {
    // The baseline records what the SERVER holds (the raw snapshot), never
    // the merged view — pending ops must stay diffable/flushable against
    // the server's actual state.
    lastApplied = snapshot
    saveLocal(merged)
    useBlackboardStore.setState({ lines: merged.lines, events: merged.events })
  } finally {
    applyingRemote = false
  }
}

// ─── Install + lifecycle ─────────────────────────────────────────────

let pollTimer: ReturnType<typeof setInterval> | null = null

/**
 * Fetch + reconcile the document notebook. Exported so a document switch
 * can force an immediate re-hydration instead of waiting up to
 * `POLL_INTERVAL_MS` for the ambient poll to notice the backend's
 * `active_document` changed underneath it (see `stores/document-store.ts`).
 */
export async function syncNotebook(): Promise<void> {
  // Retry anything a failed write left queued BEFORE fetching, so the
  // snapshot we reconcile against already includes it (and so a transient
  // failure heals within one poll interval, not never).
  await flushOutbox()
  const snap = await fetchSnapshot()
  if (snap) applyRemoteSnapshot(snap)
}

/**
 * Send what is queued now, ignoring the retry pause: a switch of document
 * calls this BEFORE asking the server to switch, so the writes still land
 * in the document they were made in (`stores/document-store.ts`).
 */
export async function flushNotebook(): Promise<void> {
  await flushOutbox(true)
}

/**
 * The server is in another document: load its notebook. Writes still queued
 * belonged to the document that was open -- the REST surface addresses the
 * active document only, so sending them now would write them into this one.
 * They are dropped, and said so.
 */
export async function enterNotebook(): Promise<void> {
  if (flushInFlight) await flushInFlight
  if (outbox.length > 0) {
    console.warn(`blackboard: ${outbox.length} unsent write(s) of the previous document were dropped on a change of document`)
    outbox.length = 0
  }
  failures = 0
  retryAt = 0
  const snap = await fetchSnapshot()
  if (snap) applyRemoteSnapshot(snap)
}

/**
 * Install the backend adapter and start syncing. Idempotent. Returns a
 * teardown that stops the poll (the adapter stays installed, the desired
 * steady state for the app).
 *
 * Call once at app bootstrap. It hydrates the document notebook from the
 * server and polls so lines other clients / an agent over MCP wrote appear
 * live. If the backend is unreachable the store keeps its
 * localStorage-seeded state and the poll keeps retrying.
 */
export function installBackendBlackboard(intervalMs: number = POLL_INTERVAL_MS): () => void {
  setBlackboardAdapter(backendBlackboardAdapter)
  // What the store started with (the cache) is the baseline: none of it is
  // new, so none of it is sent -- it may even be another document's.
  const state = useBlackboardStore.getState()
  lastApplied = { lines: state.lines, events: state.events }

  // Initial hydration.
  void syncNotebook()

  // Live updates: re-fetch and reconcile. A failed poll is a no-op
  // (offline); the next tick retries.
  // A hidden tab asks nothing (it was polling every 2.5 s behind other
  // windows); coming back to it syncs at once.
  const onVisible = () => {
    if (document.visibilityState === 'visible') void syncNotebook()
  }
  if (pollTimer === null && typeof window !== 'undefined') {
    pollTimer = setInterval(() => {
      if (document.visibilityState === 'visible') void syncNotebook()
    }, intervalMs)
    document.addEventListener('visibilitychange', onVisible)
  }

  return () => {
    if (pollTimer !== null) {
      clearInterval(pollTimer)
      pollTimer = null
    }
    if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisible)
  }
}
