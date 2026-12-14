/**
 * The finished sketches of the part, drawn on their planes (sketch audit
 * 2026-12-14: "Finish" made the sketch vanish from the view). A stand-alone
 * sketch stays drawn until the person hides it in the browser; the profile
 * a feature was built from is not drawn over the solid it became, until
 * shown (`lib/finished-sketches.ts::sketchShown`). The sketch open in the
 * sketch tool is the tool's to draw, so it is skipped here.
 *
 * What is drawn is the server's own summary of the saved sketch, through
 * the sketch tool's path code -- the same shapes the person drew.
 */
import { useMemo } from 'react'
import { Line } from '@react-three/drei'
import * as THREE from 'three'

import { useSceneStore } from '@/stores/scene-store'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { useFinishedSketches } from '@/hooks/use-finished-sketches'
import { sketchPaths, sketchPlaneOf, sketchShown } from '@/lib/finished-sketches'
import { uvToWorld } from './sketch-plane-uv'

/** The sketch colour of the sketch tool's finished lines. */
const INK = '#3498db'

export function FinishedSketches() {
  const finished = useFinishedSketches()
  const toggled = useSceneStore((s) => s.hiddenSketchIds)
  const editing = useSketchBench((s) => (s.sketchId ? (s.editOf?.targetSequence ?? null) : null))

  const strokes = useMemo(() => {
    const out: Array<{ key: string; points: THREE.Vector3[]; construction: boolean }> = []
    for (const s of finished) {
      if (s.sequence === editing || !sketchShown(s, toggled)) continue
      const plane = sketchPlaneOf(s)
      sketchPaths(s).forEach((p, i) => {
        if (p.pts.length < 2) return
        out.push({ key: `${s.sequence}-${i}`, points: p.pts.map((pt) => uvToWorld(pt, plane)), construction: p.construction })
      })
    }
    return out
  }, [finished, toggled, editing])

  if (strokes.length === 0) return null
  return (
    <group name="finished-sketches" renderOrder={998}>
      {strokes.map((l) => (
        <Line
          key={l.key}
          points={l.points}
          color={INK}
          lineWidth={l.construction ? 1 : 2}
          dashed={l.construction}
          dashSize={1.5}
          gapSize={1}
          transparent
          opacity={l.construction ? 0.7 : 0.95}
          // A sketch on a face is coincident with it: drawn on top, as the
          // generating geometry of a part is in CAD views.
          depthTest={false}
          renderOrder={998}
        />
      ))}
    </group>
  )
}
