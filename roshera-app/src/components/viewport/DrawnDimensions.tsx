/**
 * Sketch dimensions DRAWN the way an engineer reads them (U4, Varun
 * 2026-12-11: "the dimensioning lines look amazing ... ours look really
 * bad"): extension lines, a dimension line broken around the value, arrows,
 * and the value level in a dark tag with its unit dimmer -- all at one size
 * on screen whatever the zoom.
 *
 * The strokes live in one screen-sized SVG over the canvas. Each frame the
 * geometry is projected to the screen and `lib/dimension-draw.ts` lays the
 * strokes out; the SVG and the tags are updated in place, so moving the view
 * re-renders no React.
 */

import { useEffect, useRef } from 'react'
import { Html } from '@react-three/drei'
import { useFrame, useThree } from '@react-three/fiber'
import * as THREE from 'three'
import { cn } from '@/lib/utils'
import type { CSketchPlane } from '@/lib/csketch-api'
import {
  DIM,
  GLYPH,
  layoutLeader,
  layoutLinear,
  outwardNormal,
  placeGlyph,
  tagBox,
  type Box,
  type DimDrawing,
  type Px,
  type Segment,
} from '@/lib/dimension-draw'
import type { DimensionGeometry, Vec2 } from '@/lib/sketch-bench'
import { uvToWorld } from './sketch-plane-uv'

/** One constraint mark (H, V, ∥, ...): it stands just off its curve,
 *  outside the sketch, and steps inside when a dimension is there. */
export interface GlyphMark {
  id: string
  /** The point on its curve (plane units). */
  at: Vec2
  /** The curve's direction there, for a line. */
  along: Vec2 | null
  /** The centre, for a circle or arc. */
  centre: Vec2 | null
  /** Its place among the marks on the same spot. */
  fan: number
  text: string
  title: string
  picked: boolean
  onPick: () => void
}

/** One dimension to draw. */
export interface DrawnDimension {
  id: string
  geometry: DimensionGeometry
  /** `Ø`, `R` or nothing, before the digits. */
  prefix: string
  digits: string
  unit: string
  /** The tag's tooltip. */
  title: string
  picked: boolean
  onPick: () => void
  onEdit: () => void
}

interface Slot {
  g: SVGGElement | null
  halo: SVGPathElement | null
  ext: SVGPathElement | null
  line: SVGPathElement | null
  arrows: SVGPathElement | null
  tag: HTMLButtonElement | null
}

const segsPath = (segs: Segment[]): string =>
  segs.map(([p, q]) => `M${p.x.toFixed(1)} ${p.y.toFixed(1)}L${q.x.toFixed(1)} ${q.y.toFixed(1)}`).join('')

const arrowsPath = (d: DimDrawing): string =>
  d.arrows.map(([t, b1, b2]) => `M${t.x.toFixed(1)} ${t.y.toFixed(1)}L${b1.x.toFixed(1)} ${b1.y.toFixed(1)}L${b2.x.toFixed(1)} ${b2.y.toFixed(1)}Z`).join('')

/** The overlay sits at the canvas's top-left corner, covering it. */
const coverCanvas = (_el: THREE.Object3D, _camera: THREE.Camera, size: { width: number; height: number }) => [size.width / 2, size.height / 2]

export function DrawnDimensions({
  items,
  glyphs,
  plane,
  away,
  ink,
  halo,
}: {
  items: DrawnDimension[]
  glyphs: GlyphMark[]
  plane: CSketchPlane
  /** The middle of the sketch (plane units): dimensions stand away from it. */
  away: Vec2 | null
  ink: string
  /** The outline that keeps strokes readable over the model and the grid. */
  halo: string
}) {
  const slots = useRef(new Map<string, Slot>())
  const marks = useRef(new Map<string, HTMLButtonElement | null>())
  const invalidate = useThree((s) => s.invalidate)
  const scratch = useRef(new THREE.Vector3())

  const slot = (id: string): Slot => {
    let s = slots.current.get(id)
    if (!s) {
      s = { g: null, halo: null, ext: null, line: null, arrows: null, tag: null }
      slots.current.set(id, s)
    }
    return s
  }

  // The tags mount in drei's own root a moment after this render, and a
  // changed value changes a tag's width: draw again once they are in.
  useEffect(() => {
    const live = new Set(items.map((i) => i.id))
    for (const id of [...slots.current.keys()]) if (!live.has(id)) slots.current.delete(id)
    const liveMarks = new Set(glyphs.map((g) => g.id))
    for (const id of [...marks.current.keys()]) if (!liveMarks.has(id)) marks.current.delete(id)
    const raf = requestAnimationFrame(() => invalidate())
    return () => cancelAnimationFrame(raf)
  }, [items, glyphs, invalidate])

  useFrame(({ camera, size }) => {
    const v = scratch.current
    const toScreen = (uv: Vec2): Px | null => {
      v.copy(uvToWorld(uv, plane)).project(camera)
      if (v.z < -1 || v.z > 1) return null
      return { x: ((v.x + 1) / 2) * size.width, y: ((1 - v.y) / 2) * size.height }
    }
    const awayPx = away ? toScreen(away) : null
    // Read every tag's width before writing anything (one layout pass).
    const widths = items.map((it) => slots.current.get(it.id)?.tag?.offsetWidth ?? 0)
    const markWidths = glyphs.map((g) => marks.current.get(g.id)?.offsetWidth ?? 0)
    // What the marks keep clear of: every drawn dimension's value and strokes.
    const obstacles: { boxes: Box[]; segments: Segment[] } = { boxes: [], segments: [] }
    items.forEach((it, i) => {
      const s = slots.current.get(it.id)
      if (!s || !s.g || !s.tag) return
      const geo = it.geometry
      let drawing: DimDrawing | null = null
      if (geo.kind === 'linear') {
        const a = toScreen(geo.a)
        const b = toScreen(geo.b)
        drawing = a && b ? layoutLinear(a, b, awayPx, widths[i]) : null
      } else {
        const rim = toScreen(geo.rim)
        const centre = toScreen(geo.centre)
        drawing = rim && centre ? layoutLeader(rim, centre, widths[i]) : null
      }
      if (!drawing) {
        s.g.style.display = 'none'
        s.tag.style.visibility = 'hidden'
        return
      }
      s.g.style.display = ''
      obstacles.boxes.push(tagBox(drawing.tag, widths[i]))
      obstacles.segments.push(...drawing.extension, ...drawing.line)
      const strokes = segsPath([...drawing.extension, ...drawing.line])
      s.halo?.setAttribute('d', strokes)
      s.ext?.setAttribute('d', segsPath(drawing.extension))
      s.line?.setAttribute('d', segsPath(drawing.line))
      s.arrows?.setAttribute('d', arrowsPath(drawing))
      s.tag.style.visibility = 'visible'
      s.tag.style.transform = `translate(${(drawing.tag.x - widths[i] / 2).toFixed(1)}px, ${(drawing.tag.y - DIM.tagH / 2).toFixed(1)}px)`
    })
    glyphs.forEach((g, i) => {
      const el = marks.current.get(g.id)
      if (!el) return
      const at = toScreen(g.at)
      if (!at) {
        el.style.visibility = 'hidden'
        return
      }
      const unit = (p: Px): Px | null => {
        const len = Math.hypot(p.x, p.y)
        return len > 1e-6 ? { x: p.x / len, y: p.y / len } : null
      }
      let out: Px = { x: Math.SQRT1_2, y: -Math.SQRT1_2 }
      let along: Px = { x: 1, y: 0 }
      if (g.along) {
        // The line's direction on screen, from a point a little along it.
        const ahead = toScreen([g.at[0] + g.along[0] * 0.01, g.at[1] + g.along[1] * 0.01])
        const d = ahead && unit({ x: ahead.x - at.x, y: ahead.y - at.y })
        if (d) {
          along = d
          out = outwardNormal(d, at, awayPx)
        }
      } else if (g.centre) {
        const c = toScreen(g.centre)
        const r = c && unit({ x: at.x - c.x, y: at.y - c.y })
        if (r) {
          out = r
          along = { x: -r.y, y: r.x }
        }
      }
      const p = placeGlyph(at, out, along, g.fan, obstacles)
      el.style.visibility = 'visible'
      el.style.transform = `translate(${(p.x - markWidths[i] / 2).toFixed(1)}px, ${(p.y - GLYPH.half).toFixed(1)}px)`
    })
  })

  if (items.length === 0 && glyphs.length === 0) return null
  return (
    <Html fullscreen calculatePosition={coverCanvas} onOcclude={() => undefined} zIndexRange={[20, 0]} style={{ pointerEvents: 'none' }}>
      <svg width="100%" height="100%" style={{ position: 'absolute', inset: 0, overflow: 'visible', pointerEvents: 'none' }} aria-hidden="true">
        {items.map((it) => (
          <g key={it.id} ref={(el) => void (slot(it.id).g = el)} fill="none" strokeLinecap="round" strokeLinejoin="round">
            <path ref={(el) => void (slot(it.id).halo = el)} stroke={halo} strokeWidth={4} opacity={0.85} />
            <path ref={(el) => void (slot(it.id).ext = el)} stroke={it.picked ? 'var(--cad-selected)' : ink} strokeWidth={1} />
            <path ref={(el) => void (slot(it.id).line = el)} stroke={it.picked ? 'var(--cad-selected)' : ink} strokeWidth={1.2} />
            <path ref={(el) => void (slot(it.id).arrows = el)} fill={it.picked ? 'var(--cad-selected)' : ink} stroke={halo} strokeWidth={1} />
          </g>
        ))}
      </svg>
      {items.map((it) => (
        <button
          key={it.id}
          ref={(el) => void (slot(it.id).tag = el)}
          type="button"
          title={`${it.title} -- double-click to change`}
          onClick={(e) => {
            e.stopPropagation()
            it.onPick()
          }}
          onDoubleClick={(e) => {
            e.stopPropagation()
            it.onEdit()
          }}
          style={{ position: 'absolute', left: 0, top: 0, height: DIM.tagH, visibility: 'hidden', pointerEvents: 'auto' }}
          className={cn(
            'cad-focus flex items-center whitespace-nowrap rounded-[5px] bg-[#1f2937] px-1.5 font-mono text-[13px] leading-none text-[#f9fafb] shadow-sm',
            it.picked && 'ring-2 ring-[var(--cad-selected)]',
          )}
        >
          {it.prefix}
          {it.digits}
          {it.unit && <span className="ml-1 text-[11px] text-[#9ca3af]">{it.unit}</span>}
        </button>
      ))}
      {glyphs.map((g) => (
        <button
          key={g.id}
          ref={(el) => void marks.current.set(g.id, el)}
          type="button"
          title={`${g.title} -- click, then Delete removes it`}
          onClick={(e) => {
            e.stopPropagation()
            g.onPick()
          }}
          style={{ position: 'absolute', left: 0, top: 0, height: 2 * GLYPH.half, minWidth: 2 * GLYPH.half, visibility: 'hidden', pointerEvents: 'auto' }}
          className={cn(
            'cad-focus flex items-center justify-center whitespace-nowrap rounded border bg-card/90 px-1 text-[11px] leading-none text-muted-foreground shadow-sm',
            g.picked ? 'border-[var(--cad-selected)] text-foreground' : 'border-border',
          )}
        >
          {g.text}
        </button>
      ))}
    </Html>
  )
}
