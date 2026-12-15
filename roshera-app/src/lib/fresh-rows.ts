/**
 * Which steps (or parts) just appeared, so the tree can flash them once (Varun
 * 2026-12-15: "whats the visual feedback for the user?" -- a finished tool
 * should show what it made). Only steps new since the last reload of the
 * same document, and only a few at once: a document opening, or its whole
 * history arriving, is a load, not a step, and flashes nothing.
 */
const MAX_FRESH = 3

export function freshAnchors<T>(before: readonly T[] | null, now: readonly T[]): Set<T> {
  if (before === null) return new Set()
  const had = new Set(before)
  const added = now.filter((a) => !had.has(a))
  return added.length > 0 && added.length <= MAX_FRESH ? new Set(added) : new Set()
}

/** How long a fresh step's faces flash in the viewport (ms). */
export const FLASH_MS = 600

/** The viewport flash's opacity `elapsed` ms in: amber at its peak, fading at
 *  constant speed to nothing (the app's mechanical motion: no easing). */
export function flashOpacity(elapsed: number, peak = 0.55): number {
  if (elapsed <= 0) return peak
  return elapsed >= FLASH_MS ? 0 : peak * (1 - elapsed / FLASH_MS)
}
