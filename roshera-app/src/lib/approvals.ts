/**
 * APPROVAL REQUESTS
 * =================
 * The agent asks to change a part's value (a bore 10 -> 8 mm); the backend's
 * Cedar policy refuses it until a PERSON approves. This module is everything
 * under the Approval card that is not drawing: reading the backend's
 * requests, the card's state transitions, and the decision call.
 *
 * The contract (roshera-backend `policy::approvals`):
 *   GET  /api/approvals/requests?state=pending -> {"requests":[request...]}
 *   GET  /api/approvals/requests/{id}           -> request
 *   POST /api/approvals/requests/{id}/decision  {"decision","note"?}
 *                                               -> {"state","approval_id"?}
 * Errors are the API's typed error body (`error_catalog.rs`:
 * `{success:false, error_code, error, retryable, hint?}`). The app answers as
 * a PERSON: it never sends `X-Roshera-Agent` (an agent principal is refused
 * with `authority.approval_is_human`). The bearer token rides on the app's
 * global fetch interceptor (`auth.ts` `installFetchAuth`), so the store hands
 * this module plain `fetch`.
 *
 * Pure on purpose -- no `@/` imports, no `import.meta.env`, the transport
 * injected -- so `test/approvals.test.mjs` runs it under node.
 *
 * The rules the state keeps (each one a defect a 3 s poll would otherwise
 * cause):
 *  - A decision in flight or made is never re-opened by a poll that left
 *    before it landed and still lists the request pending.
 *  - A decided card stays, with its result line, after it leaves the pending
 *    list; only the person puts it away.
 *  - A failed poll changes nothing on screen (a 429 once erased Blackboard
 *    lines this way -- see `blackboard-api.ts`).
 *  - A request that leaves the pending list without a decision from this card
 *    is looked up once and closed with what the server says happened to it.
 *  - The outcome shown is the state the SERVER answered, never the button
 *    that was pressed: an approval that landed on an expired request says
 *    "Expired".
 */
import { z } from 'zod'

export const APPROVAL_STATES = ['pending', 'approved', 'declined', 'used', 'expired'] as const
export type ApprovalState = (typeof APPROVAL_STATES)[number]
export type Decision = 'approve' | 'decline'

// ── Wire shape ───────────────────────────────────────────────────────

/** A value as the agent sent it: a number, or the backend's own text. */
const valueSchema = z.union([z.number().finite(), z.string()])

const changeSchema = z.object({
  from: valueSchema,
  to: valueSchema,
  unit: z.string().nullish().transform((u) => u ?? null),
})

const requestSchema = z.object({
  id: z.string().min(1),
  action: z.string().min(1),
  // Null for a design-history request (the mould verb binds a timeline
  // parameter, not a sheet).
  drawing_id: z.string().min(1).nullish().transform((d) => d ?? null),
  dimension_id: z.string().nullish().transform((d) => d ?? null),
  summary: z.string(),
  change: changeSchema.nullish().transform((c) => c ?? null),
  requested_by: z.object({ agent: z.string(), user_id: z.string() }),
  requested_at: z.string(),
  state: z.enum(APPROVAL_STATES),
})

export type ApprovalRequest = z.infer<typeof requestSchema>
export type ApprovalChange = NonNullable<ApprovalRequest['change']>

const decisionAnswerSchema = z.object({
  state: z.enum(APPROVAL_STATES),
  approval_id: z.string().nullish(),
})

function issuesText(error: z.ZodError): string {
  return error.issues.map((i) => (i.path.length > 0 ? `${i.path.join('.')}: ${i.message}` : i.message)).join('; ')
}

export function parseApprovalRequest(
  raw: unknown,
): { ok: true; request: ApprovalRequest } | { ok: false; error: string } {
  const r = requestSchema.safeParse(raw)
  return r.success ? { ok: true, request: r.data } : { ok: false, error: issuesText(r.error) }
}

/**
 * Read `{"requests":[...]}` one request at a time: a request the app cannot
 * read is reported in `unreadable` (named by its place and id), never dropped
 * silently, and never takes the readable ones down with it.
 */
export function parseApprovalList(
  raw: unknown,
): { ok: true; requests: ApprovalRequest[]; unreadable: string[] } | { ok: false; error: string } {
  if (raw === null || typeof raw !== 'object' || !Array.isArray((raw as { requests?: unknown }).requests)) {
    return { ok: false, error: 'the answer is not {"requests": [...]}' }
  }
  const requests: ApprovalRequest[] = []
  const unreadable: string[] = []
  ;(raw as { requests: unknown[] }).requests.forEach((item, i) => {
    const r = parseApprovalRequest(item)
    if (r.ok) {
      requests.push(r.request)
      return
    }
    const id =
      item !== null && typeof item === 'object' && typeof (item as { id?: unknown }).id === 'string'
        ? ` (${(item as { id: string }).id})`
        : ''
    unreadable.push(`request ${i + 1}${id}: ${r.error}`)
  })
  return { ok: true, requests, unreadable }
}

// ── Words on the card ────────────────────────────────────────────────

/** A value exactly as sent. A number prints in its shortest exact form
 *  (`String`), never rounded: the person approves THIS value, so 12.0005 must
 *  not read as 12. Text from the backend passes through untouched -- the app
 *  never adds a symbol (a Ø) the request did not carry. */
function valueText(v: number | string): string {
  return typeof v === 'number' ? String(v) : v
}

/** `10 → 8 mm`. */
export function formatChange(change: ApprovalChange): string {
  const unit = change.unit ? ` ${change.unit}` : ''
  return `${valueText(change.from)} → ${valueText(change.to)}${unit}`
}

const pad2 = (n: number) => String(n).padStart(2, '0')

/**
 * When the agent asked, as an absolute local clock time (`09:05`), with its
 * date when it was not today (`2026-11-30 09:05`). Absolute, not "3 min ago":
 * a relative age would be a number this client computes from its own clock.
 * A time the app cannot read is shown as the server wrote it.
 */
export function formatAskedAt(iso: string, now: Date): string {
  const t = new Date(iso)
  if (Number.isNaN(t.getTime())) return iso
  const clock = `${pad2(t.getHours())}:${pad2(t.getMinutes())}`
  const sameDay =
    t.getFullYear() === now.getFullYear() && t.getMonth() === now.getMonth() && t.getDate() === now.getDate()
  return sameDay ? clock : `${t.getFullYear()}-${pad2(t.getMonth() + 1)}-${pad2(t.getDate())} ${clock}`
}

export interface ApprovalError {
  /** The sentence to show: the server's own `error` when it sent one. */
  text: string
  /** The catalog's one-step guidance, when present. */
  hint: string | null
  /** The catalog's stable `error_code`, when present. */
  code: string | null
}

/** The server's words for a failed request, from the typed error body. */
export function errorText(body: unknown, status: number): ApprovalError {
  const b = body !== null && typeof body === 'object' ? (body as Record<string, unknown>) : null
  const str = (k: string) => (b && typeof b[k] === 'string' && (b[k] as string).trim() ? (b[k] as string) : null)
  return {
    text: str('error') ?? str('message') ?? `Request failed (HTTP ${status}); the server gave no reason.`,
    hint: str('hint'),
    code: str('error_code'),
  }
}

// ── Transport ────────────────────────────────────────────────────────

export type Transport = (url: string, init?: RequestInit) => Promise<Response>

export interface ApprovalsApi {
  transport: Transport
  /** The API host; '' for the app's own origin. */
  base: string
}

async function readJson(res: Response): Promise<unknown> {
  try {
    return await res.json()
  } catch {
    return null
  }
}

function unreachable(err: unknown): string {
  return `The server could not be reached: ${err instanceof Error ? err.message : String(err)}`
}

const requestUrl = (api: ApprovalsApi, id: string) => `${api.base}/api/approvals/requests/${encodeURIComponent(id)}`

export type PendingAnswer =
  | { ok: true; requests: ApprovalRequest[]; unreadable: string[] }
  | { ok: false; error: string }

/** `GET /api/approvals/requests?state=pending`. */
export async function fetchPending(api: ApprovalsApi): Promise<PendingAnswer> {
  let res: Response
  try {
    res = await api.transport(`${api.base}/api/approvals/requests?state=pending`)
  } catch (err) {
    return { ok: false, error: unreachable(err) }
  }
  const body = await readJson(res)
  if (!res.ok) return { ok: false, error: errorText(body, res.status).text }
  const list = parseApprovalList(body)
  return list.ok ? list : { ok: false, error: `The pending list could not be read: ${list.error}` }
}

export type LookupResult =
  | { kind: 'found'; request: ApprovalRequest }
  | { kind: 'gone' }
  | { kind: 'failed'; error: string }

/** `GET /api/approvals/requests/{id}`. A 404 is `gone` (approvals live in the
 *  server's memory; a restart drops them); any other failure is `failed` --
 *  not knowing is not the same as gone. */
export async function fetchRequest(api: ApprovalsApi, id: string): Promise<LookupResult> {
  let res: Response
  try {
    res = await api.transport(requestUrl(api, id))
  } catch (err) {
    return { kind: 'failed', error: unreachable(err) }
  }
  const body = await readJson(res)
  if (res.status === 404) return { kind: 'gone' }
  if (!res.ok) return { kind: 'failed', error: errorText(body, res.status).text }
  const r = parseApprovalRequest(body)
  return r.ok ? { kind: 'found', request: r.request } : { kind: 'failed', error: r.error }
}

export type DecisionOutcome =
  | { ok: true; state: ApprovalState; approvalId: string | null }
  | { ok: false; error: ApprovalError }

/**
 * `POST /api/approvals/requests/{id}/decision` as a person: JSON, the note
 * trimmed and left out when blank, and no `X-Roshera-Agent` header.
 */
export async function postDecision(
  api: ApprovalsApi,
  id: string,
  decision: Decision,
  note: string,
): Promise<DecisionOutcome> {
  const payload: { decision: Decision; note?: string } = { decision }
  const trimmed = note.trim()
  if (trimmed) payload.note = trimmed
  let res: Response
  try {
    res = await api.transport(`${requestUrl(api, id)}/decision`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    })
  } catch (err) {
    return { ok: false, error: { text: unreachable(err), hint: null, code: null } }
  }
  const body = await readJson(res)
  if (!res.ok) return { ok: false, error: errorText(body, res.status) }
  const answer = decisionAnswerSchema.safeParse(body)
  if (!answer.success) {
    return {
      ok: false,
      error: {
        text: `The server answered HTTP ${res.status} but named no state, so whether the decision took is unknown.`,
        hint: null,
        code: null,
      },
    }
  }
  if (answer.data.state === 'pending') {
    return {
      ok: false,
      error: { text: 'The server still lists this request as pending: the decision did not take.', hint: null, code: null },
    }
  }
  return { ok: true, state: answer.data.state, approvalId: answer.data.approval_id ?? null }
}

// ── State ────────────────────────────────────────────────────────────

/**
 * - `open`     waiting on the person: buttons live.
 * - `sending`  the person pressed one; the POST is in flight.
 * - `checking` it left the pending list without a decision from here; the
 *              app is asking the server what happened to it.
 * - `resolved` closed, with `result`.
 */
export type CardPhase = 'open' | 'sending' | 'checking' | 'resolved'

/** How a card closed. `gone`: the server no longer has the request. */
export type Resolution = ApprovalState | 'gone'

export interface ApprovalCardState {
  request: ApprovalRequest
  phase: CardPhase
  /** The button pressed, while sending. */
  decision: Decision | null
  /** The note sent with the decision (trimmed). */
  note: string
  /** The last failed decision, shown under the buttons. */
  error: ApprovalError | null
  result: { state: Resolution; byYou: boolean; approvalId: string | null } | null
  /** Arrived while the board was open and has not printed yet. */
  fresh: boolean
}

export interface ApprovalsBoard {
  /** Newest request first. */
  cards: ApprovalCardState[]
  /** Requests the app could not read, in words. */
  unreadable: string[]
  /** Why the last poll failed; null once one succeeds. */
  pollError: string | null
  /** A poll has succeeded at least once. */
  loaded: boolean
}

export const initialApprovals: ApprovalsBoard = { cards: [], unreadable: [], pollError: null, loaded: false }

export type ApprovalEvent =
  | { type: 'polled'; requests: ApprovalRequest[]; unreadable: string[] }
  | { type: 'poll-failed'; error: string }
  | { type: 'sending'; id: string; decision: Decision; note: string }
  | { type: 'decided'; id: string; outcome: DecisionOutcome }
  | { type: 'checked'; id: string; result: LookupResult }
  | { type: 'dismiss'; id: string }
  | { type: 'seen'; id: string }

function askedAtMs(c: ApprovalCardState): number {
  const t = Date.parse(c.request.requested_at)
  return Number.isNaN(t) ? Number.NEGATIVE_INFINITY : t
}

/** Newest request first; a time the app cannot read sorts last. */
function newestFirst(cards: ApprovalCardState[]): ApprovalCardState[] {
  return [...cards].sort((a, b) => askedAtMs(b) - askedAtMs(a))
}

function openCard(request: ApprovalRequest, fresh: boolean): ApprovalCardState {
  return { request, phase: 'open', decision: null, note: '', error: null, result: null, fresh }
}

function closedElsewhere(c: ApprovalCardState, request: ApprovalRequest): ApprovalCardState {
  return { ...c, request, phase: 'resolved', result: { state: request.state, byYou: false, approvalId: null } }
}

function update(board: ApprovalsBoard, id: string, fn: (c: ApprovalCardState) => ApprovalCardState): ApprovalsBoard {
  let changed = false
  const cards = board.cards.map((c) => {
    if (c.request.id !== id) return c
    const next = fn(c)
    if (next !== c) changed = true
    return next
  })
  return changed ? { ...board, cards } : board
}

export function reduceApprovals(board: ApprovalsBoard, event: ApprovalEvent): ApprovalsBoard {
  switch (event.type) {
    case 'polled': {
      const listed = new Map(event.requests.map((r) => [r.id, r]))
      const known = new Set(board.cards.map((c) => c.request.id))
      const cards: ApprovalCardState[] = board.cards.map((c) => {
        // A decision in flight or made is this card's own truth: a poll that
        // left before it landed must not re-open it.
        if (c.phase === 'sending' || c.phase === 'resolved') return c
        const r = listed.get(c.request.id)
        if (r === undefined) return { ...c, phase: 'checking' }
        return r.state === 'pending' ? { ...c, request: r, phase: 'open' } : closedElsewhere(c, r)
      })
      for (const r of event.requests) {
        // Only a request still waiting becomes a card; arrivals after the
        // first look print (`fresh`), the ones already waiting do not.
        if (!known.has(r.id) && r.state === 'pending') cards.push(openCard(r, board.loaded))
      }
      return { cards: newestFirst(cards), unreadable: event.unreadable, pollError: null, loaded: true }
    }
    case 'poll-failed':
      return { ...board, pollError: event.error }
    case 'sending':
      return update(board, event.id, (c) =>
        c.phase === 'open' ? { ...c, phase: 'sending', decision: event.decision, note: event.note, error: null } : c,
      )
    case 'decided':
      return update(board, event.id, (c) => {
        if (c.phase !== 'sending') return c
        if (!event.outcome.ok) return { ...c, phase: 'open', decision: null, error: event.outcome.error }
        return {
          ...c,
          phase: 'resolved',
          result: { state: event.outcome.state, byYou: true, approvalId: event.outcome.approvalId },
        }
      })
    case 'checked':
      return update(board, event.id, (c) => {
        if (c.phase !== 'checking') return c
        const r = event.result
        if (r.kind === 'failed') return c
        if (r.kind === 'gone') return { ...c, phase: 'resolved', result: { state: 'gone', byYou: false, approvalId: null } }
        return r.request.state === 'pending' ? { ...c, request: r.request, phase: 'open' } : closedElsewhere(c, r.request)
      })
    case 'dismiss': {
      const cards = board.cards.filter((c) => !(c.request.id === event.id && c.phase === 'resolved'))
      return cards.length === board.cards.length ? board : { ...board, cards }
    }
    case 'seen':
      return update(board, event.id, (c) => (c.fresh ? { ...c, fresh: false } : c))
  }
}

/** Requests waiting on a person right now: the count badge. */
export function awaitingCount(board: ApprovalsBoard): number {
  return board.cards.filter((c) => c.phase === 'open').length
}

/** The closed card's one line, or null while it is not closed. */
export function resultLine(card: Pick<ApprovalCardState, 'phase' | 'result'>): string | null {
  if (card.phase !== 'resolved' || card.result === null) return null
  const { state, byYou } = card.result
  switch (state) {
    case 'approved':
      return byYou ? 'Approved by you · the agent may retry' : 'Approved elsewhere · the agent may retry'
    case 'declined':
      return byYou ? 'Declined' : 'Declined elsewhere'
    case 'used':
      return 'Approved · the agent has made the change'
    case 'expired':
      return 'Expired · the agent must ask again'
    case 'gone':
      return 'The server no longer has this request · the agent must ask again'
    case 'pending':
      return null
  }
}

// ── The client: polling and deciding ───────────────────────────────

export interface ApprovalsClientDeps extends ApprovalsApi {
  dispatch: (event: ApprovalEvent) => void
  getState: () => ApprovalsBoard
}

export interface ApprovalsClient {
  /** Fetch the pending list once and reconcile; then look up any card that
   *  left it without a decision from here. Concurrent calls share one run. */
  poll: () => Promise<void>
  /** Send the person's decision. A press while one is in flight, or on a
   *  card that is not open, does nothing. */
  decide: (id: string, decision: Decision, note: string) => Promise<void>
}

export function createApprovalsClient(deps: ApprovalsClientDeps): ApprovalsClient {
  let inFlight: Promise<void> | null = null
  const lookingUp = new Set<string>()

  async function lookUp(id: string): Promise<void> {
    lookingUp.add(id)
    try {
      deps.dispatch({ type: 'checked', id, result: await fetchRequest(deps, id) })
    } finally {
      lookingUp.delete(id)
    }
  }

  function poll(): Promise<void> {
    if (inFlight) return inFlight
    const run = (async () => {
      const answer = await fetchPending(deps)
      if (!answer.ok) {
        deps.dispatch({ type: 'poll-failed', error: answer.error })
        return
      }
      deps.dispatch({ type: 'polled', requests: answer.requests, unreadable: answer.unreadable })
      const vanished = deps
        .getState()
        .cards.filter((c) => c.phase === 'checking' && !lookingUp.has(c.request.id))
        .map((c) => c.request.id)
      await Promise.all(vanished.map(lookUp))
    })().finally(() => {
      inFlight = null
    })
    inFlight = run
    return run
  }

  async function decide(id: string, decision: Decision, note: string): Promise<void> {
    const card = deps.getState().cards.find((c) => c.request.id === id)
    if (!card || card.phase !== 'open') return
    deps.dispatch({ type: 'sending', id, decision, note: note.trim() })
    deps.dispatch({ type: 'decided', id, outcome: await postDecision(deps, id, decision, note) })
  }

  return { poll, decide }
}
