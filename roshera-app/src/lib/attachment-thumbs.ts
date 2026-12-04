/**
 * THE PICTURES A SENT LINE SHOWS
 * ==============================
 * A message sent with images or drawings (`prompt-attachments.ts`) records in
 * the notebook only what it carried -- names, kinds, page counts. The small
 * thumbnails its line shows live here, keyed by the line's id: in memory for
 * this session, and mirrored to this browser's storage so a reload shows them
 * again. Another browser sees the names and page counts alone.
 *
 * Never a full-size image: a thumbnail is a `data:image/...` URL of at most
 * `THUMB_EDGE_PX` (160 px), and anything over `MAX_THUMB_CHARS` is dropped
 * (the line then shows the name with a file mark). The store is bounded --
 * `MAX_THUMB_LINES` lines and `MAX_THUMB_TOTAL_CHARS` in all, oldest out
 * first -- so it never crowds out the notebook's own local mirror in the same
 * storage.
 *
 * Storage is injectable so the logic is proven under node; callers omit it
 * and get `window.localStorage`. Every storage failure (private mode, quota)
 * leaves the in-memory copy, so this session still shows the pictures.
 */

type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

export const THUMBS_KEY = 'roshera.blackboard.attachment-thumbs.v1'
/** A ≤160 px JPEG thumbnail is a few KB; anything far bigger is not one. */
export const MAX_THUMB_CHARS = 48_000
export const MAX_THUMB_LINES = 60
export const MAX_THUMB_TOTAL_CHARS = 1_000_000

type Thumbs = (string | null)[]

interface Saved {
  /** Line ids, oldest first. */
  order: string[]
  lines: Record<string, Thumbs>
}

const memory = new Map<string, Thumbs>()
const listeners = new Set<() => void>()

function defaultStorage(): StorageLike | null {
  return typeof window === 'undefined' ? null : window.localStorage
}

/** A thumbnail worth keeping: a small image data URL, else null. */
function keepable(t: string | null | undefined): string | null {
  if (typeof t !== 'string') return null
  if (!/^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(t)) return null
  return t.length <= MAX_THUMB_CHARS ? t : null
}

function load(storage: StorageLike | null): Saved {
  const empty: Saved = { order: [], lines: {} }
  if (!storage) return empty
  try {
    const raw = storage.getItem(THUMBS_KEY)
    if (!raw) return empty
    const parsed = JSON.parse(raw) as Partial<Saved>
    if (!Array.isArray(parsed.order) || typeof parsed.lines !== 'object' || parsed.lines === null) return empty
    const lines: Record<string, Thumbs> = {}
    const order: string[] = []
    for (const id of parsed.order) {
      const v = (parsed.lines as Record<string, unknown>)[id]
      if (typeof id !== 'string' || !Array.isArray(v)) continue
      lines[id] = v.map((t) => keepable(t as string | null))
      order.push(id)
    }
    return { order, lines }
  } catch {
    return empty
  }
}

function size(saved: Saved): number {
  return JSON.stringify(saved).length
}

/** Remember the thumbnails of a sent line, in attachment order. */
export function rememberThumbs(
  lineId: string,
  thumbs: readonly (string | null)[],
  storage: StorageLike | null = defaultStorage(),
): void {
  const kept = thumbs.map(keepable)
  memory.set(lineId, kept)
  for (const l of listeners) l()
  if (!storage) return
  const saved = load(storage)
  saved.order = saved.order.filter((id) => id !== lineId)
  saved.order.push(lineId)
  saved.lines[lineId] = kept
  while (saved.order.length > 1 && (saved.order.length > MAX_THUMB_LINES || size(saved) > MAX_THUMB_TOTAL_CHARS)) {
    const oldest = saved.order.shift()
    if (oldest !== undefined) delete saved.lines[oldest]
  }
  try {
    storage.setItem(THUMBS_KEY, JSON.stringify(saved))
  } catch {
    // Quota / private mode: this session keeps the in-memory copy.
  }
}

/** One shared empty answer: a stable value for `useSyncExternalStore`. */
const NONE: Thumbs = Object.freeze([]) as unknown as Thumbs

/** The thumbnails a sent line shows: this session's, else this browser's.
 *  The answer is cached, absent included, so a render reads storage once
 *  per line; `rememberThumbs` replaces it. */
export function thumbsFor(lineId: string, storage: StorageLike | null = defaultStorage()): Thumbs {
  const own = memory.get(lineId)
  if (own) return own
  const stored = load(storage).lines[lineId] ?? NONE
  memory.set(lineId, stored)
  return stored
}

/** Forget this session's copy (a reload, in tests). Storage is untouched. */
export function forgetAllThumbs(): void {
  memory.clear()
}

/** Subscribe to new thumbnails (React's `useSyncExternalStore`). */
export function subscribeThumbs(cb: () => void): () => void {
  listeners.add(cb)
  return () => listeners.delete(cb)
}
