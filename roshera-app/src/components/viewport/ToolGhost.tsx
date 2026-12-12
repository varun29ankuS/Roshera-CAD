/**
 * The open tool's preview, drawn over the model (lib/tools): the result the
 * kernel computed on a snapshot -- the rounded part, the shelled part, the
 * mirrored part, a pattern's copies, the extruded part. One ghost for every
 * tool, as the face arrow drew for Extrude alone until 2026-12-12.
 *
 * The kernel returns world-space vertices, so the mesh mounts at the root.
 * `depthWrite={false}` keeps the part visible through the ghost;
 * `DoubleSide` reads sensibly when preview normals flip mid-drag.
 */

import { useEffect, useMemo } from 'react'
import * as THREE from 'three'
import { useToolStore } from '@/stores/tool-store'

export function ToolGhost() {
  const ghost = useToolStore((s) => s.preview)
  const geometry = useMemo(() => {
    if (!ghost) return null
    const g = new THREE.BufferGeometry()
    g.setAttribute('position', new THREE.Float32BufferAttribute(ghost.vertices, 3))
    g.setAttribute('normal', new THREE.Float32BufferAttribute(ghost.normals, 3))
    g.setIndex(ghost.indices)
    return g
  }, [ghost])
  // The GPU buffers are freed when the ghost changes or goes.
  useEffect(() => () => geometry?.dispose(), [geometry])
  if (!geometry) return null
  return (
    <mesh geometry={geometry} renderOrder={1}>
      <meshStandardMaterial
        color="#ffaa00"
        transparent
        opacity={0.35}
        depthWrite={false}
        side={THREE.DoubleSide}
        metalness={0.0}
        roughness={0.8}
        // Where the ghost coincides with the unchanged part it would fight it
        // for depth and speckle; pulled toward the camera it tints evenly.
        polygonOffset
        polygonOffsetFactor={-2}
        polygonOffsetUnits={-4}
      />
    </mesh>
  )
}
