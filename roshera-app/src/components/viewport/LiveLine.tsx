/**
 * A fat line whose points change as the mouse moves (the rubber band, the
 * snap marker, a dragged point's ring), drawn with the same props as drei's
 * `<Line>`.
 *
 * Why not drei's `<Line>` (10.7.7): when its points change it builds a new
 * geometry, and its cleanup disposes the old geometry AND the material. A
 * disposed material releases its shader program; when no other line holds
 * the same program -- the dashed rubber band is usually the only dashed line
 * on screen -- three.js deletes it and compiles it again on the next frame.
 * Measured 2026-12-14: two shader links per mouse move, about 100 ms each
 * frame, while drawing a line (Varun: "ours feels laggy").
 *
 * Here the material lives as long as the line stays dashed or solid; new
 * points make a new geometry on that same material, and the old geometry is
 * disposed (its GPU buffers freed), never the material.
 */
import { useEffect, useMemo } from 'react'
import { useThree } from '@react-three/fiber'
import type * as THREE from 'three'
import { Line2 } from 'three/examples/jsm/lines/Line2.js'
import { LineGeometry } from 'three/examples/jsm/lines/LineGeometry.js'
import { LineMaterial } from 'three/examples/jsm/lines/LineMaterial.js'

export interface LiveLineProps {
  points: readonly THREE.Vector3[]
  color: string
  lineWidth?: number
  dashed?: boolean
  dashSize?: number
  gapSize?: number
  depthTest?: boolean
  renderOrder?: number
}

export function LiveLine({
  points,
  color,
  lineWidth = 1,
  dashed = false,
  dashSize = 1,
  gapSize = 1,
  depthTest = true,
  renderOrder = 0,
}: LiveLineProps) {
  const size = useThree((s) => s.size)
  // One material while dashing stays as it is (its shader is built once).
  const material = useMemo(() => new LineMaterial({ dashed }), [dashed])
  useEffect(() => () => material.dispose(), [material])
  // A new line on new points, on the same material; the old geometry's
  // buffers are freed.
  const line = useMemo(() => {
    const g = new LineGeometry()
    g.setPositions(points.flatMap((p) => [p.x, p.y, p.z]))
    const l = new Line2(g, material)
    l.computeLineDistances()
    return l
  }, [points, material])
  useEffect(() => () => line.geometry.dispose(), [line])
  return (
    <primitive object={line} renderOrder={renderOrder}>
      <primitive
        object={material}
        attach="material"
        color={color}
        linewidth={lineWidth}
        dashSize={dashSize}
        gapSize={gapSize}
        depthTest={depthTest}
        resolution={[size.width, size.height]}
      />
    </primitive>
  )
}
