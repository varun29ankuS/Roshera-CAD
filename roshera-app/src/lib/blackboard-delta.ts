/**
 * The Blackboard notebook's sync decisions, from first principles
 * (2026-12-12; Varun: "events have to have id's please").
 *
 * - Every event carries its own `id`, minted where it is born (the store's
 *   reducers here, the server for an agent's writes), sent verbatim, and the
 *   server logs a write whose event id it already holds only once.
 * - An event is new when the baseline does not hold its id -- never "past the
 *   baseline's length": comparing positions across two logs (a cache and a
 *   server, two documents) once sent a whole cached notebook, 341 lines of
 *   another document, into the active one.
 * - A write is retried only when its failure can pass, and then after a
 *   pause, so a refused write cannot keep the server's budget empty.
 *
 * Dependency free so it can be unit-tested directly
 * (`test/blackboard-delta.test.mjs`).
 */

/** The slice of an event these decisions read. */
interface EventLike {
  id?: string
  kind: string
  lineId: string
  at: number
}

/** The events of `next` whose id `baseline` does not hold, in log order. */
export function newEvents<E extends { id: string }>(baseline: readonly E[], next: readonly E[]): E[] {
  const known = new Set(baseline.map((e) => e.id))
  return next.filter((e) => !known.has(e.id))
}

/**
 * A log with every event's id: an event stored before ids existed gets a
 * stable one from its place in the append-only log --
 * `legacy-<n>-<kind>-<line>-<at>`, the same derivation as api-server's
 * `with_legacy_event_ids`. The input is not changed.
 */
export function withEventIds<E extends EventLike>(events: readonly E[]): Array<E & { id: string }> {
  return events.map((e, n) => (e.id ? (e as E & { id: string }) : { ...e, id: `legacy-${n}-${e.kind}-${e.lineId}-${e.at}` }))
}

/** Whether a failed write can succeed if tried again: no answer (0), a
 *  timeout, a rate limit or a server fault. Any other 4xx is a definite
 *  answer -- retrying cannot change it. */
export function isTransient(status: number): boolean {
  return status === 0 || status === 408 || status === 429 || status >= 500
}

/** How long to wait before the `failures`-th retry: 2.5 s doubling to a
 *  30 s cap, or the server's `Retry-After` (seconds) when it gives one. */
export function retryDelayMs(failures: number, retryAfter: string | null): number {
  const asked = retryAfter === null ? NaN : Number(retryAfter)
  if (Number.isFinite(asked) && asked >= 0) return asked * 1000
  return Math.min(2500 * 2 ** Math.max(failures - 1, 0), 30000)
}
