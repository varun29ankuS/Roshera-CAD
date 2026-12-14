/**
 * Finished sketches where a person sees them (sketch audit 2026-12-14: a
 * finished sketch was in no tree and no view, every history step read
 * "Sketch", and nothing opened it again).
 *
 * The server lists the sketches of the part as it is -- `GET
 * /api/timeline/sketches`: an undone one left out, each with its name, its
 * plane, the features built from it and what it draws (`summary`, the shape
 * the sketch tool draws). These are the words and shapes the browser, the
 * view and the history make of that list. No geometry is invented here: a
 * sketch with nothing saved to draw draws nothing.
 *
 * Only relative runtime imports: the node tests load this file directly.
 */
import type { FinishedSketch } from './csketch-api'
import type { Chapter } from './chapters-api'
import type { SketchPlane } from '@/stores/scene-store'
import { entityPaths, type EntityPath, type Vec2 } from './sketch-bench.ts'

/** Ids of finished sketches in the browser and the view (a legacy sketch
 *  session's id is a bare uuid, so the two never meet). */
const PREFIX = 'history-sketch:'

export function finishedSketchId(sequence: number): string {
  return `${PREFIX}${sequence}`
}

/** The history step a finished sketch's id names; null for any other id. */
export function sequenceOfSketchId(id: string): number | null {
  if (!id.startsWith(PREFIX)) return null
  const n = Number(id.slice(PREFIX.length))
  return Number.isInteger(n) && n >= 0 ? n : null
}

type V3 = [number, number, number]
const same = (a: V3, b: V3) => a.every((x, i) => Math.abs(x - b[i]) < 1e-9)
const atOrigin = (o: V3) => o.every((x) => Math.abs(x) < 1e-9)

/** The plane a finished sketch lies on: a standard plane when its frame is
 *  one (as the sketch tool names them), else its own frame (a face). */
export function sketchPlaneOf(s: FinishedSketch): SketchPlane {
  if (atOrigin(s.origin)) {
    if (same(s.u_axis, [1, 0, 0]) && same(s.v_axis, [0, 1, 0])) return 'xy'
    if (same(s.u_axis, [1, 0, 0]) && same(s.v_axis, [0, 0, 1])) return 'xz'
    if (same(s.u_axis, [0, 1, 0]) && same(s.v_axis, [0, 0, 1])) return 'yz'
  }
  return { origin: s.origin, u_axis: s.u_axis, v_axis: s.v_axis }
}

/** "XY", "XZ", "YZ", or "Face" for a sketch drawn on a part's face. */
export function planeWords(s: FinishedSketch): string {
  const p = sketchPlaneOf(s)
  return typeof p === 'string' ? p.toUpperCase() : 'Face'
}

/** What the sketch draws, as the sketch tool draws it. */
export function sketchPaths(s: FinishedSketch): EntityPath[] {
  return s.summary ? entityPaths(s.summary) : []
}

/** A number as a drawing writes it: at most one decimal, no trailing zero. */
function size(v: number): string {
  return String(Number(v.toFixed(1)))
}

/** "Sketch 2 · XY · 4 lines · 50 × 33 mm": its name, its plane, what it is
 *  made of and how big it is -- what the history and the browser say. */
export function sketchWords(s: FinishedSketch): string {
  const head = `${s.name} · ${planeWords(s)}`
  const d = s.summary
  if (!d) return head
  const counts: [number, string][] = [
    [d.lines.length, 'line'],
    [d.circles.length, 'circle'],
    [(d.arcs ?? []).length, 'arc'],
    [(d.rectangles ?? []).length, 'rectangle'],
    [(d.ellipses ?? []).length, 'ellipse'],
    [(d.polylines ?? []).length, 'polyline'],
    [(d.splines ?? []).length, 'spline'],
  ]
  const made = counts
    .filter(([n]) => n > 0)
    .map(([n, what]) => `${n} ${what}${n === 1 ? '' : 's'}`)
  const pts: Vec2[] = sketchPaths(s).flatMap((p) => p.pts)
  if (made.length === 0 || pts.length === 0) return head
  const xs = pts.map((p) => p[0])
  const ys = pts.map((p) => p[1])
  const w = Math.max(...xs) - Math.min(...xs)
  const h = Math.max(...ys) - Math.min(...ys)
  return `${head} · ${made.join(', ')} · ${size(w)} × ${size(h)} mm`
}

/** The sketch a feature was built from, when it was built from one. */
export function sketchOfChapter(c: Pick<Chapter, 'events'>, list: FinishedSketch[]): FinishedSketch | undefined {
  return list.find((s) => s.used_by.some((seq) => c.events.includes(seq)))
}

/** The sketches no feature was built from: they stand alone in the browser. */
export function looseSketches(list: FinishedSketch[]): FinishedSketch[] {
  return list.filter((s) => s.used_by.length === 0)
}

/**
 * Whether the view draws a finished sketch. A stand-alone sketch is drawn
 * until the person hides it; the profile a feature was built from is not
 * drawn over the solid it became, until the person shows it -- as CAD views
 * do. `toggled` holds the sketches the person switched from that default.
 */
export function sketchShown(s: FinishedSketch, toggled: Set<string>): boolean {
  const standsAlone = s.used_by.length === 0
  return standsAlone !== toggled.has(finishedSketchId(s.sequence))
}

/**
 * A sketch step's picture: the sketch's own lines fitted into a `px` square
 * tile with `pad` around them, y up (a drawing's sense), aspect kept and
 * centred. Empty when nothing was saved to draw.
 */
export function sketchThumb(
  s: FinishedSketch,
  px: number,
  pad: number,
): { points: Vec2[]; construction: boolean }[] {
  const paths = sketchPaths(s).filter((p) => p.pts.length > 1)
  const all = paths.flatMap((p) => p.pts)
  if (all.length === 0) return []
  const xs = all.map((p) => p[0])
  const ys = all.map((p) => p[1])
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)]
  const inner = px - 2 * pad
  const span = Math.max(x1 - x0, y1 - y0) || 1
  const k = inner / span
  const ox = pad + (inner - (x1 - x0) * k) / 2
  const oy = pad + (inner - (y1 - y0) * k) / 2
  return paths.map((p) => ({
    points: p.pts.map(([x, y]) => [ox + (x - x0) * k, oy + (y1 - y) * k] as Vec2),
    construction: p.construction,
  }))
}
