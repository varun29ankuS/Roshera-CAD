/**
 * The three origin planes, drawn while New sketch is open, to pick in the
 * view (Varun 2026-12-14: "when selecting xy, yz, or xz, there should be
 * small planes highlighted which should show plane when hovered ... and user
 * must be able to select the plane through clicking .. visual feedback is
 * very very important"). SolidCraft: hovering the origin plane square tints
 * it, one click starts the sketch.
 *
 * Each plane is a square at the origin, tinted in its normal's axis colour
 * (XY blue, XZ green, YZ red), a constant size on screen. Under the cursor
 * it brightens and its edge thickens, with a hand cursor; a click sets the
 * tool's plane and starts the sketch -- the same path the panel's buttons
 * take. Only when the plane is the nearest thing under the cursor: a part's
 * face in front of it still gets the click (it starts a sketch on the face).
 */
import { useEffect, useRef, useState } from 'react'
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber'
import { Html, Line } from '@react-three/drei'
import * as THREE from 'three'

import { useToolStore } from '@/stores/tool-store'
import { commitTool } from '@/lib/tools/tools'

type PlaneId = 'xy' | 'xz' | 'yz'

const PLANES: { id: PlaneId; label: string; color: string; rotation: [number, number, number] }[] = [
  // planeGeometry lies in its local XY: rotate it onto each origin plane.
  { id: 'xy', label: 'XY', color: '#3b82f6', rotation: [0, 0, 0] },
  { id: 'xz', label: 'XZ', color: '#22c55e', rotation: [Math.PI / 2, 0, 0] },
  { id: 'yz', label: 'YZ', color: '#ef4444', rotation: [0, Math.PI / 2, 0] },
]

/** The squares' size on screen, in pixels. */
const SIZE_PX = 140

export function OriginPlanes() {
  const open = useToolStore((s) => s.id) === 'new-sketch'
  if (!open) return null
  return <Planes />
}

function Planes() {
  const [hover, setHover] = useState<PlaneId | null>(null)
  const group = useRef<THREE.Group>(null)
  const { camera, size } = useThree()
  // The view draws on demand: draw once now, so the frame below sizes the
  // squares the moment they appear (every camera move draws again).
  const invalidate = useThree((s) => s.invalidate)
  useEffect(() => invalidate(), [invalidate])

  // A constant size on screen, whatever the zoom.
  useFrame(() => {
    const g = group.current
    if (!g) return
    let worldPerPx: number
    if ((camera as THREE.OrthographicCamera).isOrthographicCamera) {
      const c = camera as THREE.OrthographicCamera
      worldPerPx = (c.top - c.bottom) / c.zoom / size.height
    } else {
      const c = camera as THREE.PerspectiveCamera
      worldPerPx = (2 * c.position.length() * Math.tan((c.fov * Math.PI) / 360)) / size.height
    }
    g.scale.setScalar(Math.max(worldPerPx * SIZE_PX, 1e-6))
  })

  // A hand over a plane a click would pick.
  useEffect(() => {
    if (!hover) return
    document.body.style.cursor = 'pointer'
    return () => {
      document.body.style.cursor = ''
    }
  }, [hover])

  const nearest = (e: ThreeEvent<PointerEvent | MouseEvent>, id: PlaneId) =>
    e.intersections[0]?.object.userData.originPlane === id

  return (
    <group ref={group} name="origin-planes">
      {PLANES.map((p) => {
        const hot = hover === p.id
        const edge: THREE.Vector3[] = [
          [0, 0],
          [1, 0],
          [1, 1],
          [0, 1],
          [0, 0],
        ].map(([u, v]) => new THREE.Vector3(u, v, 0))
        return (
          <group key={p.id} rotation={p.rotation}>
            <mesh
              position={[0.5, 0.5, 0]}
              userData={{ originPlane: p.id }}
              onPointerOver={(e) => {
                if (!nearest(e, p.id)) return
                e.stopPropagation()
                setHover(p.id)
              }}
              onPointerMove={(e) => {
                if (nearest(e, p.id)) setHover(p.id)
                else if (hover === p.id) setHover(null)
              }}
              onPointerOut={() => setHover((h) => (h === p.id ? null : h))}
              onClick={(e) => {
                if (!nearest(e, p.id)) return
                e.stopPropagation()
                useToolStore.getState().setText('plane', p.id)
                void commitTool()
              }}
            >
              <planeGeometry args={[1, 1]} />
              <meshBasicMaterial
                color={p.color}
                transparent
                opacity={hot ? 0.45 : 0.18}
                side={THREE.DoubleSide}
                depthWrite={false}
              />
            </mesh>
            {/* The outline shows through a part in front, so every plane can be
                found; the click still goes to whatever is nearest. */}
            <Line
              points={edge}
              color={p.color}
              lineWidth={hot ? 3.5 : 2}
              transparent
              opacity={hot ? 1 : 0.85}
              depthTest={false}
              renderOrder={20}
            />
            <Html position={[0.9, 0.9, 0]} center style={{ pointerEvents: 'none' }}>
              <span
                className="select-none rounded px-1 font-mono text-[11px] font-semibold"
                style={{ color: p.color, background: hot ? 'rgba(255,255,255,0.9)' : 'transparent' }}
              >
                {p.label}
              </span>
            </Html>
          </group>
        )
      })}
    </group>
  )
}
