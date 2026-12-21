import { useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react'
import { DEFAULT_VIEW, drawMeshSketch, sketchColors, type OrbitView, type SketchMesh } from '@/lib/concept-renderer'
import { nextReveal, prefersReducedMotion, revealStart, REVEAL_STEP_MS } from '@/lib/sketch-style'
import { useSceneStore } from '@/stores/scene-store'
import { useThemeStore } from '@/stores/theme-store'
import { PartMeshContext } from './part-mesh-context'

/**
 * PART SKETCH -- the real part, drawn in the pencil look (round B1, 2026-12-21)
 * ============================================================================
 * Varun 12-21: "I wanted to see sketched parts in blackboard". The part is
 * drawn from the mesh the viewport already holds for it (the scene object
 * whose kernel solid id is `partId`), through the shared offscreen renderer
 * (`drawMeshSketch`), in the viewport Sketch mode's own look. It is a REAL,
 * certified part shown in a sketch look, so it carries no "concept" chip; the
 * card around it keeps the part's own certificate chip.
 *
 * Drag, the arrow keys, double-click to reset; prints top to bottom in the
 * fixed steps when it first appears (none under reduced motion). A part the
 * scene does not hold (another document, not loaded yet) is said in words.
 */

function useScenePartMesh(partId: number): SketchMesh | null {
  return useSceneStore((s) => {
    for (const o of s.objects.values()) if (o.analyticalGeometry?.solidId === partId) return o.mesh
    return null
  })
}

export function PartSketch({ partId, size, label }: { partId: number; size: number; label: string }) {
  const resolve = useContext(PartMeshContext)
  const sceneMesh = useScenePartMesh(partId)
  const mesh = resolve ? resolve(partId) : sceneMesh
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const viewRef = useRef<OrbitView>({ ...DEFAULT_VIEW })
  const dragRef = useRef<{ x: number; y: number } | null>(null)
  const frameRef = useRef<number | null>(null)
  const [reveal, setReveal] = useState(() => revealStart(prefersReducedMotion()))
  const [noGl, setNoGl] = useState(false)
  // Ink and paper are read from the theme at draw time: a theme switch redraws.
  const theme = useThemeStore((s) => s.theme)

  useEffect(() => {
    if (reveal >= 1) return
    const t = window.setTimeout(() => setReveal(nextReveal(reveal)), REVEAL_STEP_MS)
    return () => window.clearTimeout(t)
  }, [reveal])

  const draw = useMemo(
    () => () => {
      const canvas = canvasRef.current
      if (!canvas || !mesh) return
      const dpr = Math.min(2, window.devicePixelRatio || 1)
      const px = Math.round(size * dpr)
      if (canvas.width !== px) canvas.width = px
      if (canvas.height !== px) canvas.height = px
      if (!drawMeshSketch(canvas, { mesh, view: viewRef.current, reveal, colors: sketchColors() })) setNoGl(true)
    },
    [mesh, reveal, size],
  )

  useEffect(() => {
    draw()
  }, [draw, theme])

  useEffect(
    () => () => {
      if (frameRef.current !== null) window.cancelAnimationFrame(frameRef.current)
    },
    [],
  )
  const schedule = () => {
    if (frameRef.current !== null) return
    frameRef.current = window.requestAnimationFrame(() => {
      frameRef.current = null
      draw()
    })
  }
  const turn = (dYaw: number, dPitch: number) => {
    const v = viewRef.current
    v.yaw += dYaw
    v.pitch = Math.max(-1.45, Math.min(1.45, v.pitch + dPitch))
    schedule()
  }
  const onPointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    e.stopPropagation()
    dragRef.current = { x: e.clientX, y: e.clientY }
    try {
      e.currentTarget.setPointerCapture(e.pointerId)
    } catch {
      /* not capturable: drag without capture */
    }
  }
  const onPointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    const d = dragRef.current
    if (!d) return
    e.stopPropagation()
    turn(-(e.clientX - d.x) * 0.012, (e.clientY - d.y) * 0.012)
    dragRef.current = { x: e.clientX, y: e.clientY }
  }
  const onPointerUp = (e: PointerEvent<HTMLCanvasElement>) => {
    dragRef.current = null
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
  }
  const onKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    const step = Math.PI / 12
    const keys: Record<string, [number, number]> = { ArrowLeft: [step, 0], ArrowRight: [-step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] }
    const k = keys[e.key]
    if (!k) return
    e.preventDefault()
    e.stopPropagation()
    turn(k[0], k[1])
  }

  const box = 'shrink-0 overflow-hidden rounded-md border border-border/70 bg-background'
  if (!mesh || noGl) {
    return (
      <div className={`${box} flex items-center justify-center p-1 text-center text-[11px] leading-tight text-muted-foreground`} style={{ width: size, height: size }}>
        {noGl ? 'No WebGL here to draw the part' : 'Part not open in this document'}
      </div>
    )
  }
  return (
    <div className={box} style={{ width: size, height: size }}>
      <canvas
        ref={canvasRef}
        className="block h-full w-full cursor-grab touch-none active:cursor-grabbing cad-focus"
        tabIndex={0}
        role="img"
        aria-label={`${label}, drawn from its own mesh. Drag or use the arrow keys to turn it.`}
        title="Drag to turn · arrow keys · double-click to reset"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onDoubleClick={(e) => {
          e.stopPropagation()
          viewRef.current = { ...DEFAULT_VIEW }
          schedule()
        }}
        onKeyDown={onKeyDown}
      />
    </div>
  )
}
