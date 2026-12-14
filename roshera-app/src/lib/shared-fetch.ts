/**
 * One request for many simultaneous readers of the same server state.
 *
 * Several panels read the document's chapters (status bar, Blackboard,
 * feature tree, timeline strip, feature locations), each through its own
 * `useChapters`. Each asked the server separately, so every model change and
 * every tab switch sent the same `GET /api/timeline/chapters/main` four or
 * five times at once, and that route replays and certifies the history on
 * the server every time.
 *
 * The sharing rule keeps every reader correct: a reader reacting to a change
 * at time `changedAt` may share an in-flight request only if that request
 * STARTED at or after `changedAt`, so it cannot have been answered from the
 * state before the change. A finished request is never reused (this is not
 * a cache), and a failure reaches every reader that shared it.
 */
export type Coalesce<T> = (key: string, changedAt: number, start: () => Promise<T>) => Promise<T>

export function createCoalescer<T>(now: () => number = () => performance.now()): Coalesce<T> {
  const inFlight = new Map<string, { startedAt: number; promise: Promise<T> }>()
  return (key, changedAt, start) => {
    const have = inFlight.get(key)
    if (have && have.startedAt >= changedAt) return have.promise
    const startedAt = now()
    const promise: Promise<T> = start().finally(() => {
      if (inFlight.get(key)?.promise === promise) inFlight.delete(key)
    })
    inFlight.set(key, { startedAt, promise })
    return promise
  }
}

/**
 * How long a reload reacting to a change made at `now` waits before it starts.
 * The first change after a quiet spell reloads at once (an undo must show
 * now, not after a pause); a change inside `settleMs` of the last start waits
 * for that window to close, so a burst of edits (a pattern's instances)
 * still costs one more load, not one per edit.
 */
export function settleDelay(now: number, lastStart: number | null, settleMs: number): number {
  if (lastStart === null) return 0
  return Math.max(0, lastStart + settleMs - now)
}

/**
 * Whether the answer to reload number `request` may be shown when reload
 * number `shown` is on screen. Reloads are numbered as they are asked for,
 * so a larger number reflects a later state: an older answer never replaces
 * a newer one, but an answer superseded only by a reload still on its way is
 * newer than what is shown, and showing it now beats a blank wait.
 */
export function newerAnswer(request: number, shown: number): boolean {
  return request > shown
}
