/**
 * A `SceneSync` frame as a batch against the scene the person is looking at.
 *
 * The server sends one `SceneSync` after it rebuilds the live model from the
 * history (an undo, a redo, a size edit, a deleted step): the parts as they
 * are now. It is authoritative for WHICH parts exist and what they look like
 * geometrically; it knows nothing of what the person did in the app to a part
 * that is still there -- hid it, locked it, gave it a colour -- so those stay.
 * Parts the rebuild no longer has are deletes, which the store's batch prunes
 * from the selection, the shown dimensions and the pinned measurements.
 *
 * It used to clear the whole scene: hidden parts came back, colours and locks
 * were lost, the selection went and every sketch left the tree (2026-12-11).
 *
 * Pure module so it runs under `node --test`.
 */
import type { CADObject } from '@/stores/scene-store'

export function sceneSyncBatch(
  current: ReadonlyMap<string, CADObject>,
  incoming: readonly CADObject[],
): { upserts: CADObject[]; deletes: string[] } {
  const present = new Set(incoming.map((o) => o.id))
  const deletes = [...current.keys()].filter((id) => !present.has(id))
  const upserts = incoming.map((o) => {
    const mine = current.get(o.id)
    if (!mine) return o
    return {
      ...o,
      visible: mine.visible,
      locked: mine.locked,
      // The frame carries a default material: a colour the person gave the
      // part must not be erased by a rebuild.
      material: mine.material,
      parentId: o.parentId ?? mine.parentId,
      assembly: o.assembly ?? mine.assembly,
    }
  })
  return { upserts, deletes }
}
