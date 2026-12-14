/**
 * The sketch workbench's drawing surface (Varun 2026-11-14). Draws the open
 * constraint sketch on its plane -- curves, points, construction dashed,
 * the selection highlighted -- and turns clicks into the active tool's
 * input. A mouse move updates only the rubber band and the snap marker
 * (`useBenchCursor`); the sketch itself re-renders when the sketch changes.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Html } from '@react-three/drei'
import { LiveLine } from './LiveLine'
import { useThree, type ThreeEvent } from '@react-three/fiber'
import * as THREE from 'three'
import { useThemeStore } from '@/stores/theme-store'
import { cn } from '@/lib/utils'
import { typeSizeKey, useBenchCursor, useSketchBench, useTypedSizes } from '@/stores/sketch-bench-store'
import { useDockWidth } from '@/stores/dock-store'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { useSceneStore } from '@/stores/scene-store'
import {
  anchorOf,
  CONSTRAINT_GLYPH,
  controlPolygons,
  crossings,
  dimensionGeometry,
  entityPaths,
  markFrame,
  overlaps,
  PICK_TOOLS,
  pickEntity,
  planPaths,
  planShape,
  sameRef,
  showsMark,
  sketchCentroid,
  snap,
  snapWhileDragging,
  hoverPick,
  snapTargets,
  TOOL_CLICKS,
  sketchSnapStep,
  snapGlyph,
  liveSizes,
  keepInView,
  applyTyped,
  parseTyped,
  type LiveSize,
  type BenchTool,
  type Click,
  type SnapKind,
  type TypedSizes,
  type Vec2,
} from '@/lib/sketch-bench'
import type { CSketchPlane, EntityRef } from '@/lib/csketch-api'
import { planeMeshPosition, planeMeshQuaternion, pointToPlaneUV, uvToWorld } from './sketch-plane-uv'
import { DrawnDimensions, type DrawnDimension, type GlyphMark } from './DrawnDimensions'

/** The capture plane's size (mm): big enough that the cursor never runs off it. */
const PLANE_SIZE = 20000
/** Snap / pick reach on screen, in pixels. */
const REACH_PX = 9

/** Colours, by theme: ink for geometry, amber for the selection and snaps. */
function palette(dark: boolean) {
  return {
    ink: dark ? '#e6e8eb' : '#1d2430',
    construction: dark ? '#7f8ea3' : '#6b7a90',
    selected: '#F2A516',
    ghost: dark ? '#9fd0ff' : '#2f7fd8',
    snap: '#F2A516',
    bad: '#e5484d',
    cross: dark ? '#c084fc' : '#9333ea',
    tint: dark ? '#3b82f6' : '#2563eb',
    /** What a click would pick, under the cursor. */
    hover: dark ? '#60a5fa' : '#2563eb',
  }
}

/** World size of one screen pixel at `p` -- reach scales with zoom. */
function worldPerPixel(camera: THREE.Camera, p: THREE.Vector3, heightPx: number): number {
  if ((camera as THREE.OrthographicCamera).isOrthographicCamera) {
    const c = camera as THREE.OrthographicCamera
    return (c.top - c.bottom) / c.zoom / heightPx
  }
  const c = camera as THREE.PerspectiveCamera
  const d = c.position.distanceTo(p)
  return (2 * d * Math.tan((c.fov * Math.PI) / 360)) / heightPx
}

function lift(pts: Vec2[], plane: CSketchPlane): THREE.Vector3[] {
  return pts.map((p) => uvToWorld(p, plane))
}

export function SketchBenchCanvas() {
  const sketchId = useSketchBench((s) => s.sketchId)
  if (!sketchId) return null
  return <BenchSurface />
}

function BenchSurface() {
  const plane = useSketchBench((s) => s.plane)
  const summary = useSketchBench((s) => s.summary)
  const selection = useSketchBench((s) => s.selection)
  const ghost = useSketchBench((s) => s.ghost)
  const dark = useThemeStore((s) => s.theme) === 'dark'
  const colors = palette(dark)
  const { camera, size } = useThree()
  const reachRef = useRef(1)

  const paths = useMemo(() => (summary ? entityPaths(summary) : []), [summary])
  const cross = useMemo(() => (summary ? crossings(summary) : []), [summary])
  const overlapping = useMemo(() => (summary ? overlaps(summary).flat() : []), [summary])
  const targets = useMemo(
    () => [...(summary ? snapTargets(summary) : []), ...cross.map((c) => ({ at: c.at, kind: 'midpoint' as const }))],
    [summary, cross],
  )
  // Marker size follows zoom (a few pixels on screen), updated when the
  // zoom changes enough to show -- not on every mouse move.
  const [mark, setMark] = useState(0.5)
  // A sketch point being dragged (select tool): where it is now.
  const [drag, setDrag] = useState<{ id: string; at: Vec2 } | null>(null)
  const dragRef = useRef<{ id: string; at: Vec2 } | null>(null)
  // Where the drag's button went down (screen px): the solver follows the
  // cursor only once the mouse has moved past a click.
  const dragFromRef = useRef<{ x: number; y: number; live: boolean } | null>(null)
  const known = useMemo(() => new Map<string, Vec2>((summary?.points ?? []).map((p) => [p.id, [p.x, p.y]])), [summary])
  // What a click would pick (Varun 2026-12-14: nothing highlighted on hover,
  // so a person could not tell which line a click would take).
  const [hover, setHover] = useState<EntityRef | null>(null)
  const [originHot, setOriginHot] = useState(false)
  // A drawing tool's cursor is a crosshair over the sketch (a hand over what
  // a pick tool would take, below).
  const tool = useSketchBench((s) => s.tool)
  const [over, setOver] = useState(false)
  useEffect(() => {
    if (!over || hover || originHot || tool === 'select') return
    document.body.style.cursor = 'crosshair'
    return () => {
      document.body.style.cursor = ''
    }
  }, [over, hover, originHot, tool])
  // A hand over what a click would pick.
  useEffect(() => {
    if (!hover && !originHot) return
    document.body.style.cursor = 'pointer'
    return () => {
      document.body.style.cursor = ''
    }
  }, [hover, originHot])

  const toUv = useCallback(
    (e: ThreeEvent<PointerEvent>): Vec2 => {
      reachRef.current = REACH_PX * worldPerPixel(camera, e.point, size.height)
      return pointToPlaneUV(e.point, plane)
    },
    [camera, size.height, plane],
  )

  const onMove = useCallback(
    (e: ThreeEvent<PointerEvent>) => {
      const uv = toUv(e)
      setOver(true)
      const m = reachRef.current * 0.5
      if (Math.abs(m - mark) > mark * 0.15) setMark(m)
      // The grid the cursor snaps to is the grid drawn on screen.
      const halfHeight = (reachRef.current / REACH_PX) * size.height * 0.5
      const grid = sketchSnapStep(halfHeight, useSketchBench.getState().grid > 0)
      const cursor = useBenchCursor.getState()
      if (cursor.step !== grid) cursor.setStep(grid)
      const dragging = dragRef.current
      const snapped = dragging
        ? snapWhileDragging(uv, targets, dragging.id, { reach: reachRef.current, grid })
        : snap(uv, targets, { reach: reachRef.current, grid, axes: true })
      cursor.set(snapped)
      if (!dragging && summary) {
        const tool = useSketchBench.getState().tool
        const under = hoverPick(tool, uv, paths, summary, reachRef.current)
        setHover((h) => (h === under || (h && under && sameRef(h, under)) ? h : under))
        // The origin lights up where a click would pick it.
        setOriginHot(!under && (tool === 'select' || tool === 'dimension') && Math.hypot(uv[0], uv[1]) < reachRef.current)
      }
      if (dragRef.current) {
        dragRef.current = { id: dragRef.current.id, at: snapped.at }
        setDrag(dragRef.current)
        const from = dragFromRef.current
        if (from && !from.live) {
          const dx = e.nativeEvent.clientX - from.x
          const dy = e.nativeEvent.clientY - from.y
          from.live = dx * dx + dy * dy > 16
        }
        if (from?.live) useSketchBench.getState().dragMove(dragRef.current.id, snapped.at)
      }
    },
    [toUv, targets, mark, summary, paths, size.height],
  )

  // Click vs. drag: orbiting the view over the plane must not place points.
  const onDown = useCallback(
    (e: ThreeEvent<PointerEvent>) => {
      if (e.nativeEvent.button !== 0) return
      const x0 = e.nativeEvent.clientX
      const y0 = e.nativeEvent.clientY
      const uv = toUv(e)
      const additive = e.nativeEvent.shiftKey || e.nativeEvent.ctrlKey || e.nativeEvent.metaKey
      const start = useSketchBench.getState()
      // Select tool on a point: drag it; the solver moves what it drives.
      const under = start.summary ? pickEntity(uv, paths, start.summary, reachRef.current) : null
      if (start.tool === 'select' && under && 'Point' in under) {
        dragRef.current = { id: under.Point, at: uv }
        dragFromRef.current = { x: x0, y: y0, live: false }
        useSceneStore.getState().setGizmoDragging(true)
      }
      const onUp = (up: PointerEvent) => {
        window.removeEventListener('pointerup', onUp)
        const dragged = dragRef.current
        dragRef.current = null
        dragFromRef.current = null
        setDrag(null)
        useSceneStore.getState().setGizmoDragging(false)
        if (up.button !== 0) return
        const dx = up.clientX - x0
        const dy = up.clientY - y0
        if (dx * dx + dy * dy > 16) {
          if (dragged) void useSketchBench.getState().dragEnd(dragged.id, dragged.at)
          return
        }
        const bench = useSketchBench.getState()
        const s = bench.summary
        const hit = s ? pickEntity(uv, paths, s, reachRef.current) : null
        if (bench.tool === 'select' || bench.tool === 'dimension') {
          bench.selectConstraint(null)
          // The origin is pickable: dimension a line or point to it.
          if (!hit && Math.hypot(uv[0], uv[1]) < reachRef.current) {
            void bench.pickOrigin(additive || bench.tool === 'dimension')
            return
          }
          bench.select(hit, additive || bench.tool === 'dimension')
          return
        }
        if (PICK_TOOLS.has(bench.tool)) {
          const at = useBenchCursor.getState().at
          void bench.pick(at?.at ?? uv, hit, at?.pointId)
          return
        }
        const snapped = useBenchCursor.getState().at ?? snap(uv, targets, { reach: reachRef.current, grid: useBenchCursor.getState().step, axes: true })
        // Sizes typed for this shape hold; the click gives the direction.
        const { typed } = useTypedSizes.getState()
        if (Object.keys(typed).length > 0) {
          bench.click(applyTyped(bench.tool, bench.clicks, snapped.at, typed), typed)
          return
        }
        bench.click({ at: snapped.at, ...(snapped.pointId ? { pointId: snapped.pointId } : {}) })
      }
      window.addEventListener('pointerup', onUp)
    },
    [toUv, paths, targets],
  )

  const onDouble = useCallback(() => useSketchBench.getState().endChain(), [])
  const onOut = useCallback(() => {
    useBenchCursor.getState().set(null)
    setHover(null)
    setOver(false)
    setOriginHot(false)
  }, [])

  const isSelected = (ref: Parameters<typeof sameRef>[0]) => selection.some((r) => sameRef(r, ref))
  const ghostPaths = useMemo(() => planPaths(ghost, known), [ghost, known])

  return (
    <group name="sketch-bench">
      <mesh
        position={planeMeshPosition(plane)}
        quaternion={planeMeshQuaternion(plane)}
        onPointerMove={onMove}
        onPointerDown={onDown}
        onPointerOut={onOut}
        onDoubleClick={onDouble}
        renderOrder={-1}
      >
        <planeGeometry args={[PLANE_SIZE, PLANE_SIZE]} />
        <meshBasicMaterial color={colors.tint} opacity={0.04} transparent side={THREE.DoubleSide} depthWrite={false} />
      </mesh>

      {paths.map((p) => {
        const sel = isSelected(p.ref)
        const bad = overlapping.some((r) => sameRef(r, p.ref))
        const hot = !sel && hover !== null && sameRef(hover, p.ref)
        return (
          <LiveLine
            key={JSON.stringify(p.ref)}
            points={lift(p.pts, plane)}
            color={sel ? colors.selected : hot ? colors.hover : bad ? colors.bad : p.construction ? colors.construction : colors.ink}
            lineWidth={sel ? 3 : hot ? 3.5 : 2}
            dashed={p.construction}
            dashSize={1.2}
            gapSize={0.8}
            depthTest={false}
            renderOrder={5}
          />
        )
      })}

      {(summary ? controlPolygons(summary) : []).map((pts, i) => (
        <LiveLine
          key={`hull-${i}`}
          points={lift(pts, plane)}
          color={colors.construction}
          lineWidth={1}
          dashed
          dashSize={0.6}
          gapSize={0.6}
          depthTest={false}
          renderOrder={4}
        />
      ))}

      {ghostPaths.map((pts, i) => (
        <LiveLine key={`ghost-${i}`} points={lift(pts, plane)} color={colors.ink} lineWidth={2} depthTest={false} renderOrder={5} />
      ))}

      {cross.map((c, i) => {
        const r = mark
        return (
          <LiveLine
            key={`x-${i}`}
            points={lift(
              [
                [c.at[0] - r, c.at[1] - r],
                [c.at[0] + r, c.at[1] + r],
                [c.at[0], c.at[1]],
                [c.at[0] - r, c.at[1] + r],
                [c.at[0] + r, c.at[1] - r],
              ],
              plane,
            )}
            color={colors.cross}
            lineWidth={1.5}
            depthTest={false}
            renderOrder={6}
          />
        )
      })}

      {/* The origin, where a click would pick it: a ring, as a point's. */}
      {originHot && !drag && (
        <LiveLine
          points={lift(
            Array.from({ length: 17 }, (_, i) => {
              const t = (i / 16) * 2 * Math.PI
              const r = mark * 1.4
              return [r * Math.cos(t), r * Math.sin(t)] as Vec2
            }),
            plane,
          )}
          color={colors.hover}
          lineWidth={2.5}
          depthTest={false}
          renderOrder={9}
        />
      )}

      {/* A hovered point: a ring round it, as the drag ring. */}
      {hover && 'Point' in hover && !drag && known.has(hover.Point) && (
        <LiveLine
          points={lift(
            Array.from({ length: 17 }, (_, i) => {
              const t = (i / 16) * 2 * Math.PI
              const at = known.get(hover.Point) as Vec2
              const r = mark * 1.2
              return [at[0] + r * Math.cos(t), at[1] + r * Math.sin(t)] as Vec2
            }),
            plane,
          )}
          color={colors.hover}
          lineWidth={2}
          depthTest={false}
          renderOrder={9}
        />
      )}

      {drag && (
        <LiveLine
          points={lift(
            Array.from({ length: 13 }, (_, i) => {
              const t = (i / 12) * 2 * Math.PI
              const r = mark * 1.2
              return [drag.at[0] + r * Math.cos(t), drag.at[1] + r * Math.sin(t)] as Vec2
            }),
            plane,
          )}
          color={colors.selected}
          lineWidth={2.5}
          depthTest={false}
          renderOrder={9}
        />
      )}

      <BenchPoints colors={colors} />
      <ConstraintMarks dark={dark} ink={colors.ink} />
      <RubberBand colors={colors} known={known} mark={mark} />
      <LiveSizeTags />
    </group>
  )
}

/** Sketch points as dots, constant on screen; fixed points filled amber. */
function BenchPoints({ colors }: { colors: ReturnType<typeof palette> }) {
  const plane = useSketchBench((s) => s.plane)
  const points = useSketchBench((s) => s.summary?.points)
  const selection = useSketchBench((s) => s.selection)
  const geom = useMemo(() => {
    const g = new THREE.BufferGeometry()
    const pts = points ?? []
    const pos = new Float32Array(pts.length * 3)
    const col = new Float32Array(pts.length * 3)
    const ink = new THREE.Color(colors.ink)
    const amber = new THREE.Color(colors.selected)
    pts.forEach((p, i) => {
      const w = uvToWorld([p.x, p.y], plane)
      pos.set([w.x, w.y, w.z], i * 3)
      const sel = selection.some((r) => 'Point' in r && r.Point === p.id)
      const c = sel || p.is_fixed ? amber : ink
      col.set([c.r, c.g, c.b], i * 3)
    })
    g.setAttribute('position', new THREE.BufferAttribute(pos, 3))
    g.setAttribute('color', new THREE.BufferAttribute(col, 3))
    return g
  }, [points, plane, selection, colors.ink, colors.selected])
  if (!points || points.length === 0) return null
  return (
    <points geometry={geom} renderOrder={6}>
      <pointsMaterial size={7} sizeAttenuation={false} vertexColors depthTest={false} transparent />
    </points>
  )
}

/** What the tool would build from the clicks so far plus the cursor, and the snap marker. */
function RubberBand({ colors, known, mark }: { colors: ReturnType<typeof palette>; known: Map<string, Vec2>; mark: number }) {
  const plane = useSketchBench((s) => s.plane)
  const tool = useSketchBench((s) => s.tool)
  const clicks = useSketchBench((s) => s.clicks)
  const sides = useSketchBench((s) => s.sides)
  const snapped = useBenchCursor((s) => s.at)
  const typed = useTypedSizes((s) => s.typed)
  // Typed sizes hold the preview; the cursor gives the direction.
  const cursor = useMemo(() => effectiveCursor(tool, clicks, snapped, typed), [tool, clicks, snapped, typed])
  const band = useMemo(() => {
    if (!cursor || tool === 'select' || clicks.length === 0) return []
    const all = [...clicks, { at: cursor.at, ...(cursor.pointId ? { pointId: cursor.pointId } : {}), ...(cursor.exact ? { exact: true } : {}) }]
    const need = TOOL_CLICKS[tool]
    // Two-step tools whose last click is a direction (arcs, slot) preview
    // the first stretch as a straight line until the last click is due.
    if (typeof need === 'number' && need === 3 && all.length === 2) return [[all[0].at, all[1].at]]
    const kind = tool === 'line' ? 'line' : tool
    return planPaths(planShape(kind, all, { sides }), known)
  }, [cursor, tool, clicks, sides, known])
  // What the cursor snapped to, in that kind's own mark, a few pixels across
  // whatever the zoom (`mark` follows it).
  const marker = useMemo(() => (cursor && tool !== 'select' ? snapGlyph(cursor.kind, cursor.at, mark * 1.3) : []), [cursor, tool, mark])
  return (
    <>
      {band.map((pts, i) => (
        <LiveLine key={`band-${i}`} points={lift(pts, plane)} color={colors.ghost} lineWidth={1.5} dashed dashSize={0.8} gapSize={0.5} depthTest={false} renderOrder={7} />
      ))}
      {marker.map((pts, i) => (
        <LiveLine key={`snap-${i}`} points={lift(pts, plane)} color={colors.snap} lineWidth={2} depthTest={false} renderOrder={8} />
      ))}
    </>
  )
}

/** Where a size's tag sits from its point: beside a vertical edge, under
 *  the start of a line for its angle, above everything else. */
const TAG_OFFSET: Partial<Record<LiveSize['key'], string>> = {
  height: 'translate(75%, 0)',
  angle: 'translate(-120%, 60%)',
}

/** A size's text: "40 mm", "53.13°", "Ø10 mm". */
function sizeText(f: LiveSize): string {
  const v = Number(f.value.toFixed(2))
  return f.unit === 'deg' ? `${v}°` : `${f.prefix ?? ''}${v} mm`
}

const tagAt = new THREE.Vector3()

/** Where a size tag goes on screen: its point, kept in the visible part of
 *  the view (`keepInView`) -- a shape running past the view, or under the
 *  docked Blackboard, still shows the size being typed. */
function tagPosition(cover: number) {
  return (el: THREE.Object3D, camera: THREE.Camera, size: { width: number; height: number }): number[] => {
    const p = tagAt.setFromMatrixPosition(el.matrixWorld).project(camera)
    return keepInView([(p.x + 1) * (size.width / 2), (1 - p.y) * (size.height / 2)], size, { right: cover })
  }
}

/** The cursor the preview and the sizes read: where typed sizes put the
 *  next click, else the snapped cursor. */
function effectiveCursor(
  tool: BenchTool,
  clicks: Click[],
  snapped: (Click & { kind: SnapKind }) | null,
  typed: TypedSizes,
): (Click & { kind: SnapKind }) | null {
  if (!snapped || clicks.length === 0 || Object.keys(typed).length === 0) return snapped
  return { ...applyTyped(tool, clicks, snapped.at, typed), kind: 'none' }
}

/** The sizes of the shape being drawn, at its geometry, as it is drawn
 *  (Varun 2026-12-14: "the dimensions are visible even when one is drawing
 *  ... not only after its drawn"); before the first click, the cursor's X and
 *  Y beside it. While a shape is drawn a size can be typed ("the dimensions
 *  are editable even while drawing the circle or rectangle"): a digit opens
 *  the first size for typing, Tab moves to the next, Enter places the shape
 *  with them (they stay on it as dimensions), Esc stops typing. A typed size
 *  is held, in amber; the cursor still gives the direction. Its own
 *  component: a mouse move redraws these tags only. */
function LiveSizeTags() {
  const plane = useSketchBench((s) => s.plane)
  const tool = useSketchBench((s) => s.tool)
  const clicks = useSketchBench((s) => s.clicks)
  const snapped = useBenchCursor((s) => s.at)
  const typed = useTypedSizes((s) => s.typed)
  const active = useTypedSizes((s) => s.active)
  const text = useTypedSizes((s) => s.text)
  const cursor = useMemo(() => effectiveCursor(tool, clicks, snapped, typed), [tool, clicks, snapped, typed])
  const sizes = useMemo(() => liveSizes(tool, clicks, cursor), [tool, clicks, cursor])
  // The Blackboard docks over the view's right side except in Assembly.
  const dockPx = useDockWidth()
  const overlaid = useDocModeStore((s) => s.mode) !== 'assembly'
  const placeTag = useMemo(() => tagPosition(overlaid ? dockPx : 0), [overlaid, dockPx])

  if (sizes.length === 0) return null
  const tag = 'whitespace-nowrap rounded border bg-card/95 px-1.5 font-mono text-[11.5px] leading-5 tabular-nums shadow-sm'
  if (sizes[0].key === 'x') {
    const [x, y] = sizes
    return (
      <Html position={uvToWorld(x.at, plane)} zIndexRange={[30, 0]} style={{ pointerEvents: 'none' }}>
        <div className={cn(tag, 'border-border text-foreground')} style={{ transform: 'translate(14px, 12px)' }}>
          X {Number(x.value.toFixed(2))} Y {Number(y.value.toFixed(2))}
        </div>
      </Html>
    )
  }

  // Every key in the box goes to the one rule for a size's keys
  // (`typeSizeKey`), and the box shows the stored text: it never edits its
  // own text. drei's <Html> draws its contents a render behind, so a box
  // that edited itself built on a stale value -- Tab then "25" typed fast
  // stored "5" (found live 2026-12-14).
  const onFieldKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!typeSizeKey(e.key, e.shiftKey)) return
    e.preventDefault()
    e.stopPropagation()
  }

  return (
    <>
      {sizes.map((f) => {
        const held = typed[f.key] !== undefined
        const typing = active === f.key
        const bad = typing && text.trim() !== '' && parseTyped(f.key, text) === null
        return (
          <Html
            key={f.key}
            position={uvToWorld(f.at, plane)}
            calculatePosition={placeTag}
            center
            zIndexRange={[30, 0]}
            style={{ pointerEvents: typing ? 'auto' : 'none' }}
          >
            <div style={{ transform: TAG_OFFSET[f.key] ?? 'translate(0, -120%)' }}>
              {typing ? (
                <input
                  autoFocus
                  aria-label={`Type the ${f.key}`}
                  value={text}
                  readOnly
                  onKeyDown={onFieldKey}
                  className={cn(
                    tag,
                    'w-20 text-foreground outline-none ring-2',
                    bad ? 'border-destructive ring-destructive/40' : 'border-amber-500 ring-amber-400/40',
                  )}
                />
              ) : (
                <div className={cn(tag, held ? 'border-amber-500 bg-amber-50 text-amber-900 dark:bg-amber-950 dark:text-amber-200' : 'border-border text-sky-700 dark:text-sky-300')}>
                  {sizeText(f)}
                </div>
              )}
            </div>
          </Html>
        )
      })}
    </>
  )
}

/** Constraint glyphs and dimensions ON the sketch, as established
 *  sketchers show them: click a glyph to pick it (Delete removes it);
 *  double-click a dimension to change it. A length, distance, diameter or
 *  radius is DRAWN (extension lines, arrows, the value in a tag); an angle
 *  or a coordinate is its value at the anchor. */
function ConstraintMarks({ dark, ink }: { dark: boolean; ink: string }) {
  const plane = useSketchBench((s) => s.plane)
  const summary = useSketchBench((s) => s.summary)
  const constraints = useSketchBench((s) => s.constraints)
  const picked = useSketchBench((s) => s.selectedConstraint)
  const { marks, drawn, glyphs } = useMemo(() => {
    const drawn: DrawnDimension[] = []
    const glyphs: GlyphMark[] = []
    if (!summary) return { marks: [], drawn, glyphs }
    // Several marks on one entity fan out instead of stacking.
    const seen = new Map<string, number>()
    const marks = constraints.flatMap((c) => {
      if (!showsMark(c.entities, summary)) return []
      const t = c.constraint_type
      if ('Dimensional' in t) {
        const [kind, raw] = Object.entries(t.Dimensional)[0] as [string, number]
        if (typeof raw !== 'number') return []
        const geometry = dimensionGeometry(kind, c.entities, summary)
        if (geometry) {
          const value = raw
          drawn.push({
            id: c.id,
            geometry,
            prefix: kind === 'Diameter' ? 'Ø' : kind === 'Radius' ? 'R' : '',
            digits: `${Number(value.toFixed(3))}`,
            unit: 'mm',
            title: kind,
            picked: false,
            onPick: () => useSketchBench.getState().selectConstraint(c.id),
            onEdit: () => useSketchBench.getState().setEditing({ id: c.id, kind, value, unit: 'mm' }),
          })
          return []
        }
      }
      const at = anchorOf(c.entities, summary)
      if (!at) return []
      const key = `${at[0].toFixed(3)},${at[1].toFixed(3)}`
      const n = seen.get(key) ?? 0
      seen.set(key, n + 1)
      if ('Geometric' in t) {
        const name = typeof t.Geometric === 'string' ? t.Geometric : 'IntersectionAngle'
        const frame = markFrame(c.entities, summary)
        if (frame) {
          glyphs.push({
            id: c.id,
            at: frame.at,
            along: frame.along,
            centre: frame.centre,
            fan: n,
            text: CONSTRAINT_GLYPH[name] ?? name.slice(0, 2),
            title: name,
            picked: false,
            onPick: () => useSketchBench.getState().selectConstraint(c.id),
          })
        }
        return []
      }
      const [kind, raw] = Object.entries(t.Dimensional)[0] as [string, number]
      // The origin point's own X = 0 / Y = 0 locks: its amber dot says it is
      // fixed; two "0" tags at the origin are noise.
      if ((kind === 'XCoordinate' || kind === 'YCoordinate') && raw === 0 && Math.hypot(at[0], at[1]) < 1e-9) return []
      const deg = kind === 'Angle'
      const value = deg ? (raw * 180) / Math.PI : raw
      const prefix = kind === 'Diameter' ? 'Ø' : kind === 'Radius' ? 'R' : ''
      return [{ id: c.id, at, n, text: `${prefix}${Number(value.toFixed(3))}${deg ? '°' : ''}`, title: kind, dim: value, unit: deg ? '°' : 'mm' }]
    })
    return { marks, drawn, glyphs }
  }, [summary, constraints])
  const away = useMemo(() => (summary ? sketchCentroid(summary) : null), [summary])
  const items = useMemo(() => drawn.map((d) => (d.id === picked ? { ...d, picked: true } : d)), [drawn, picked])
  const pickedGlyphs = useMemo(() => glyphs.map((g) => (g.id === picked ? { ...g, picked: true } : g)), [glyphs, picked])
  return (
    <>
      <DrawnDimensions items={items} glyphs={pickedGlyphs} plane={plane} away={away} ink={ink} halo={dark ? '#0b0f14' : '#fafbfc'} />
      {marks.map((m) => (
        <Html key={m.id} position={uvToWorld(m.at, plane)} center zIndexRange={[20, 0]} style={{ pointerEvents: 'none' }}>
          <button
            type="button"
            title={m.dim === null ? `${m.title} -- click, then Delete removes it` : `${m.title} -- double-click to change`}
            onClick={(e) => {
              e.stopPropagation()
              useSketchBench.getState().selectConstraint(m.id)
            }}
            onDoubleClick={(e) => {
              e.stopPropagation()
              if (m.dim === null) return
              useSketchBench.getState().setEditing({ id: m.id, kind: m.title, value: m.dim, unit: m.unit === '°' ? 'deg' : 'mm' })
            }}
            style={{ pointerEvents: 'auto', transform: `translate(${10 + m.n * 14}px, ${-10 - m.n * 2}px)` }}
            className={cn(
              'cad-focus whitespace-nowrap rounded border px-1 text-[11px] leading-4 shadow-sm',
              m.dim === null ? 'min-w-4 bg-card/90 text-muted-foreground' : 'bg-card font-medium text-foreground',
              picked === m.id ? 'border-[var(--cad-selected)] text-foreground' : 'border-border',
            )}
          >
            {m.text}
          </button>
        </Html>
      ))}
    </>
  )
}
