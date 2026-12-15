/**
 * Which steps just appeared, so the tree can flash them once (Varun
 * 2026-12-15: "whats the visual feedback for the user?" -- a finished tool
 * should show what it made). Only steps new since the last reload of the
 * same document, and only a few at once: a document opening, or its whole
 * history arriving, is a load, not a step, and flashes nothing.
 */
const MAX_FRESH = 3

export function freshAnchors(before: readonly number[] | null, now: readonly number[]): Set<number> {
  if (before === null) return new Set()
  const had = new Set(before)
  const added = now.filter((a) => !had.has(a))
  return added.length > 0 && added.length <= MAX_FRESH ? new Set(added) : new Set()
}
