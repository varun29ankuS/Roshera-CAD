/**
 * The Target panel's client for the part graph (vault spec
 * 2026-12-07-part-graph-design.md, D7/D8 and §12.6; api-server
 * `part_graph.rs`):
 *
 * - `GET  /api/part-graph`                  the target, each node's status, the certificate
 * - `POST /api/part-graph/target/approve`   `{target_hash}`: a logged-in person approves what they see
 * - `POST /api/part-graph/target/waive`     `{node, reason}`: a logged-in person waives one node
 *
 * The part: these calls address the open document exactly as every other
 * viewport call does -- no `X-Roshera-Part-Id` (the app sends it nowhere), so
 * the server takes its active-document model and finds the one targeted part
 * in it (`part_graph.rs::graph_of`).
 *
 * Who may approve is the server's decision (Cedar, `part_graph.cedar`); the
 * fetch interceptor in `auth.ts` attaches the person's login. A refusal comes
 * back as a {@link PartGraphError} carrying the rule that refused it and its
 * reason in words, never a bare status.
 *
 * No runtime imports: the node tests load this file directly.
 */
import type { ApproveResult, PartGraph, WaiveResult } from './part-graph'

const API_HOST: string =
  (import.meta as { env?: { VITE_API_URL?: string } }).env?.VITE_API_URL ?? ''

/** Error codes the client itself raises before anything is sent. */
export type ClientRefusal = 'reason_required' | 'hash_required' | 'unreachable' | 'unreadable'

/**
 * A refusal or failure of a part-graph call, typed.
 *
 * - `code`: the server's `error_code` (`policy_denied`, `target_changed`,
 *   `target_undefined`, `target_declare_refused`, ...) or a {@link ClientRefusal}.
 * - `policies`: the Cedar rule ids that refused it (`details.decision.policies`).
 * - `message`: the reason in words, with the rule named when there is one.
 */
export class PartGraphError extends Error {
  readonly code: string
  readonly status: number
  readonly policies: string[]
  /** The server's reason in words, without the rule id. */
  readonly reason: string
  /** The server's `details`, when it sent any. */
  readonly details: Record<string, unknown> | null

  constructor(
    code: string,
    status: number,
    reason: string,
    policies: string[] = [],
    details: Record<string, unknown> | null = null,
  ) {
    super(policies.length > 0 ? `${reason} (rule ${policies.join(', ')})` : reason)
    this.name = 'PartGraphError'
    this.code = code
    this.status = status
    this.policies = policies
    this.reason = reason
    this.details = details
  }
}

/** The server's refusal sentence is "<action> is refused by policy <ids>: <words>; nothing was changed". */
const REFUSED = /is refused by policy [^:]+:\s*(.*)$/s

function capitalise(s: string): string {
  return s.length > 0 ? s.charAt(0).toUpperCase() + s.slice(1) : s
}

/** The reason in a server error body, in words. */
function reasonOf(body: Record<string, unknown> | null, status: number): string {
  const text = body && typeof body.error === 'string' ? body.error.trim() : ''
  if (text) {
    const m = REFUSED.exec(text)
    return capitalise(m ? m[1].trim() : text)
  }
  if (status === 401) return 'You are not logged in: log in to the app and try again'
  return `The server refused it (status ${status}) and gave no reason`
}

function policiesOf(body: Record<string, unknown> | null): string[] {
  const details = body?.details as { decision?: { policies?: unknown } } | undefined
  const p = details?.decision?.policies
  return Array.isArray(p) ? p.filter((x): x is string => typeof x === 'string') : []
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  let r: Response
  try {
    r = await fetch(`${API_HOST}${path}`, init)
  } catch {
    throw new PartGraphError('unreachable', 0, 'The server could not be reached')
  }
  let body: Record<string, unknown> | null = null
  try {
    const data: unknown = await r.json()
    body = data && typeof data === 'object' ? (data as Record<string, unknown>) : null
  } catch {
    body = null
  }
  if (!r.ok) {
    const code = body && typeof body.error_code === 'string' ? body.error_code : `http_${r.status}`
    const details =
      body && body.details && typeof body.details === 'object'
        ? (body.details as Record<string, unknown>)
        : null
    throw new PartGraphError(code, r.status, reasonOf(body, r.status), policiesOf(body), details)
  }
  if (!body) throw new PartGraphError('unreadable', r.status, 'The server answered with nothing readable')
  return body as T
}

function post<T>(path: string, payload: unknown): Promise<T> {
  return call<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  })
}

/** The open document's part graph: its target, each node's status, the certificate. */
export function fetchPartGraph(): Promise<PartGraph> {
  return call<PartGraph>('/api/part-graph')
}

/**
 * Approve the target the person is looking at. `shownHash` is the hash of the
 * graph the panel displays; it is sent as it is and never refetched, so an
 * approval names exactly what was reviewed (a target amended meanwhile is
 * refused as `target_changed`).
 */
export function approveTarget(shownHash: string): Promise<ApproveResult> {
  if (!shownHash.trim()) {
    return Promise.reject(
      new PartGraphError('hash_required', 0, 'There is no target on screen to approve'),
    )
  }
  return post<ApproveResult>('/api/part-graph/target/approve', { target_hash: shownHash })
}

/** Waive one node with the person's reason. An empty reason is refused here, before anything is sent. */
export function waiveNode(node: string, reason: string): Promise<WaiveResult> {
  const why = reason.trim()
  if (!why) {
    return Promise.reject(
      new PartGraphError('reason_required', 0, `A waiver of ${node} needs your reason`),
    )
  }
  return post<WaiveResult>('/api/part-graph/target/waive', { node, reason: why })
}

/**
 * The GET answers that mean "nothing to show here" rather than a failure, in
 * words; `null` for any other error. The server's own text for these names
 * request fields and headers, and its `details.candidates` holds solid
 * numbers or part keys, so neither is shown.
 *
 * - `target_declare_refused`: the part has no target.
 * - `part_graph_scope_unresolved` with part keys (strings) as candidates: the
 *   document holds more than one targeted part and the app names none.
 * - `part_graph_scope_unresolved` otherwise: the document has no target.
 */
export function noTargetWords(e: unknown): string | null {
  if (!(e instanceof PartGraphError)) return null
  if (e.code === 'target_declare_refused') return 'No target is declared for this part yet.'
  if (e.code !== 'part_graph_scope_unresolved') return null
  const candidates = e.details?.candidates
  const manyTargets =
    Array.isArray(candidates) && candidates.length > 1 && candidates.every((c) => typeof c === 'string')
  return manyTargets
    ? 'This document holds more than one part with a target, and the app cannot yet say which one to show.'
    : 'No target is declared on this document yet.'
}
