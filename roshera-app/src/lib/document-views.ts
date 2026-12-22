/**
 * Where each open document was being looked at from.
 *
 * Returning to a tab used to fit the whole model again, so the zoom and angle
 * someone had set up were lost on every switch. The view is kept when a
 * document is left and put back when it is entered. It lasts as long as the
 * page: a document opened afresh is fitted.
 *
 * The viewport owns the camera; it lends it here with `bindLiveView`.
 */
import type { CameraPose } from '@/lib/camera-memory'

interface LiveView {
  /** The view on screen now, or null while there is no camera. */
  read: () => CameraPose | null
  show: (pose: CameraPose) => void
}

let live: LiveView | null = null
const kept = new Map<string, CameraPose>()

/** The viewport offers its camera. Returns the way to take it back. */
export function bindLiveView(view: LiveView): () => void {
  live = view
  return () => {
    if (live === view) live = null
  }
}

/** Remember the view on screen as `documentId`'s. */
export function keepDocumentView(documentId: string | null): void {
  const pose = documentId === null ? null : (live?.read() ?? null)
  if (documentId !== null && pose) kept.set(documentId, pose)
}

/** Put `documentId`'s own view back. False when there is none to put back:
 *  the caller fits the model instead. */
export function returnToDocumentView(documentId: string | null): boolean {
  const pose = documentId === null ? undefined : kept.get(documentId)
  if (!pose || !live) return false
  live.show(pose)
  return true
}
