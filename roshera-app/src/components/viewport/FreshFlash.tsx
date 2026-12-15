/**
 * The faces a tool just made, washed amber once and faded to nothing over
 * 600 ms at constant speed (Varun 2026-12-15: "whats the visual feedback for
 * the user?" -- a finished tool should show what it made, in the view as in
 * the tree). The steps come from the tree (stores/fresh-steps-store); their
 * faces from the same feature location the tree's selection highlight uses.
 * Nothing under reduced motion.
 */
import { useEffect, useMemo, useState } from 'react'
import { useFrame, useThree } from '@react-three/fiber'
import { useSceneStore } from '@/stores/scene-store'
import { useFeatureLocationStore } from '@/stores/feature-location-store'
import { useFreshSteps } from '@/stores/fresh-steps-store'
import { facePositions } from '@/lib/face-positions'
import { FLASH_MS, flashOpacity, freshAnchors } from '@/lib/fresh-rows'
import { useDocumentStore } from '@/stores/document-store'
import { TintMesh } from './face-tint'

const AMBER = '#F2A516'
/** A step whose faces are found later than this (ms) is not flashed. */
const LATE_MS = 3000

const reducedMotion = () => typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true

export function FreshFlash() {
  const anchors = useFreshSteps((s) => s.anchors)
  const at = useFreshSteps((s) => s.at)
  const located = useFeatureLocationStore((s) => s.located)
  const meshRefs = useSceneStore((s) => s.meshRefs)
  const objects = useSceneStore((s) => s.objects)
  const invalidate = useThree((s) => s.invalidate)
  const [opacity, setOpacity] = useState(0)

  // A part that just appeared (a primitive, a boolean's result) has no step
  // faces to find: it flashes whole. Same rule as the tree's steps -- only a
  // few new at once, never on load or on a document switch.
  const order = useSceneStore((s) => s.objectOrder)
  const epoch = useDocumentStore((s) => s.epoch)
  const orderKey = order.join(',')
  const [parts, setParts] = useState<{ key: string; epoch: number; ids: string[]; fresh: string[]; seq: number; stepAt: number }>(() => ({
    key: orderKey,
    epoch,
    ids: order,
    fresh: [],
    seq: 0,
    stepAt: at,
  }))
  if (parts.key !== orderKey || parts.epoch !== epoch) {
    const fresh = [...freshAnchors(parts.epoch === epoch ? parts.ids : null, order)]
    setParts({ key: orderKey, epoch, ids: order, fresh, seq: fresh.length > 0 ? parts.seq + 1 : parts.seq, stepAt: at })
  } else if (parts.stepAt !== at && parts.fresh.length > 0) {
    // A later step: the part made before it is not news any more.
    setParts({ ...parts, fresh: [], stepAt: at })
  }
  // A flash is new when either source moves: steps (stamped by their store)
  // or parts (counted here); its clock starts on the render loop.
  const flashKey = `${at}|${parts.seq}`

  const tints = useMemo(() => {
    if ((anchors.length === 0 && parts.fresh.length === 0) || reducedMotion()) return []
    const out: Float32Array[] = []
    for (const id of parts.fresh) {
      const mesh = meshRefs.get(id)
      const faceIds = objects.get(id)?.mesh.faceIds
      if (!mesh?.geometry || !faceIds) continue
      const tint = facePositions(mesh, faceIds, new Set(faceIds))
      if (tint) out.push(tint)
    }
    for (const a of anchors) {
      const hit = located.get(a)
      if (!hit) continue
      const mesh = meshRefs.get(hit.objectId)
      const faceIds = objects.get(hit.objectId)?.mesh.faceIds
      if (!mesh?.geometry || !faceIds) continue
      const tint = facePositions(mesh, faceIds, new Set(hit.faceIds))
      if (tint) out.push(tint)
    }
    return out
  }, [anchors, located, meshRefs, objects, parts])

  // A new flash asks for its first frame (the loop draws on demand).
  useEffect(() => {
    if (tints.length > 0) invalidate()
  }, [flashKey, tints, invalidate])

  // The flash starts when the new step's faces are known -- they are found a
  // moment after the step appears -- not when it was made; a step whose
  // faces take longer than LATE_MS to find is not flashed late.
  const [start, setStart] = useState<{ key: string; t: number } | null>(null)

  // The fade runs on the render loop, which draws on demand: each frame of
  // the flash asks for the next until it is over.
  useFrame(() => {
    if (tints.length === 0) return
    const now = performance.now()
    if (!start || start.key !== flashKey) {
      // Steps whose faces were found too late are not flashed late; a new
      // part is flashed as it appears.
      if (parts.fresh.length > 0 || now - at <= LATE_MS) setStart({ key: flashKey, t: now })
      invalidate()
      return
    }
    const elapsed = now - start.t
    const next = flashOpacity(elapsed)
    if (next !== opacity) setOpacity(next)
    if (elapsed < FLASH_MS) invalidate()
  })

  if (tints.length === 0 || opacity <= 0) return null
  return (
    <group>
      {tints.map((t, i) => (
        <TintMesh key={i} positions={t} color={AMBER} opacity={opacity} />
      ))}
    </group>
  )
}
