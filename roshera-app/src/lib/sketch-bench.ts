/**
 * The sketch workbench's drawing logic (Varun 2026-11-14: "the sketching
 * is severely underworked ... nothing compared to how state of art works").
 *
 * Pure functions, no React and no network:
 *  - `planShape`: what a tool's clicks BUILD. Real sketch geometry, as a CAD
 *    sketcher builds it -- shared corner points, lines between them, and the
 *    constraints added as you draw (a rectangle is held square, a level line
 *    is Horizontal) -- so a sketch can be dimensioned and edited afterwards.
 *    The plan is a list of steps the store sends in order; later steps name
 *    earlier ones by key (`k:<n>`) or an existing point by `id:<uuid>`.
 *  - `snap`, `inferAxis`: where a click lands.
 *  - `entityPaths`, `pickEntity`: what to draw, and what a click hits.
 */

import type { CSketchPlane, CSketchSummary, EntityRef, GeometricConstraint, SketchSolveReport } from './csketch-api'
import { gridStep } from './grid-rule.ts'

export type Vec2 = [number, number]

/** The draw tools, plus Select. */
export type BenchTool =
  | 'select'
  | 'line'
  | 'centerline'
  | 'rectangle'
  | 'center-rectangle'
  | 'circle'
  | 'arc3'
  | 'arc-center'
  | 'polygon'
  | 'slot'
  | 'spline'
  | 'point'
  // Modify tools: a click picks what they act on.
  | 'trim'
  | 'extend'
  | 'fillet'
  | 'chamfer'
  | 'mirror'
  | 'circular-pattern'
  | 'dimension'

/** Tools whose click PICKS an existing entity (or place) to act on. */
export const PICK_TOOLS: ReadonlySet<BenchTool> = new Set<BenchTool>([
  'trim',
  'extend',
  'fillet',
  'chamfer',
  'mirror',
  'circular-pattern',
])

/** Clicks a tool needs; `chain` keeps going until Esc / Enter. */
export const TOOL_CLICKS: Record<BenchTool, number | 'chain'> = {
  select: 0,
  line: 'chain',
  centerline: 2,
  rectangle: 2,
  'center-rectangle': 2,
  circle: 2,
  arc3: 3,
  'arc-center': 3,
  polygon: 2,
  slot: 3,
  spline: 'chain',
  point: 1,
  trim: 0,
  extend: 0,
  fillet: 0,
  chamfer: 0,
  mirror: 0,
  'circular-pattern': 0,
  dimension: 0,
}

/** A click, snapped; `pointId` when it landed on an existing point. */
export interface Click {
  at: Vec2
  pointId?: string
  /** Placed by typed sizes: exactly here, never nudged level or plumb. */
  exact?: boolean
}

/** A reference to a sketch point: a step's key, or `id:<existing uuid>`. */
export type Ref = string

export type PlanOp =
  | { op: 'point'; key: Ref; at: Vec2 }
  | { op: 'line'; key: Ref; a: Ref; b: Ref; construction?: boolean }
  | { op: 'circle'; key: Ref; c: Vec2; r: number }
  /** An arc ON its end points `a` -> `b` (counter-clockwise when `ccw`);
   *  centre and angles are what it draws as until the server answers. */
  | { op: 'arc'; key: Ref; a: Ref; b: Ref; c: Vec2; r: number; start: number; end: number; ccw: boolean; large: boolean }
  | { op: 'spline'; key: Ref; points: Ref[]; degree: number }
  | {
      op: 'constrain'
      kind: GeometricConstraint
      refs: { kind: 'Point' | 'Line' | 'Arc' | 'Circle'; ref: Ref }[]
    }

/** Below this a size is no size (sketch units are millimetres). */
const EPS = 1e-6
/** A line within this angle of level / plumb is drawn level / plumb. */
const AXIS_SNAP_RAD = (3 * Math.PI) / 180
const TAU = 2 * Math.PI

const norm = (a: number) => ((a % TAU) + TAU) % TAU

/** Level / plumb inference for a line a -> b. */
export function inferAxis(a: Vec2, b: Vec2): 'Horizontal' | 'Vertical' | null {
  const dx = b[0] - a[0]
  const dy = b[1] - a[1]
  if (Math.hypot(dx, dy) < EPS) return null
  const ang = Math.abs(Math.atan2(dy, dx))
  if (ang < AXIS_SNAP_RAD || Math.PI - ang < AXIS_SNAP_RAD) return 'Horizontal'
  if (Math.abs(ang - Math.PI / 2) < AXIS_SNAP_RAD) return 'Vertical'
  return null
}

/** The arc from `a` to `b` through `m`, counter-clockwise from `start`
 *  to `end` (radians, start in [0, 2pi), end > start); null if collinear. */
export function arcThrough(a: Vec2, m: Vec2, b: Vec2): { c: Vec2; r: number; start: number; end: number } | null {
  const d = 2 * (a[0] * (m[1] - b[1]) + m[0] * (b[1] - a[1]) + b[0] * (a[1] - m[1]))
  if (Math.abs(d) < EPS) return null
  const a2 = a[0] * a[0] + a[1] * a[1]
  const m2 = m[0] * m[0] + m[1] * m[1]
  const b2 = b[0] * b[0] + b[1] * b[1]
  const cx = (a2 * (m[1] - b[1]) + m2 * (b[1] - a[1]) + b2 * (a[1] - m[1])) / d
  const cy = (a2 * (b[0] - m[0]) + m2 * (a[0] - b[0]) + b2 * (m[0] - a[0])) / d
  const r = Math.hypot(a[0] - cx, a[1] - cy)
  const angA = norm(Math.atan2(a[1] - cy, a[0] - cx))
  const angM = norm(Math.atan2(m[1] - cy, m[0] - cx))
  const angB = norm(Math.atan2(b[1] - cy, b[0] - cx))
  // Counter-clockwise from A, is M met before B? Then A -> B; else B -> A.
  const toM = norm(angM - angA)
  const toB = norm(angB - angA)
  const [s, e] = toM < toB ? [angA, angB] : [angB, angA]
  return { c: [cx, cy], r, start: s, end: s + norm(e - s) }
}

/** Builds plan steps with fresh keys. */
class Planner {
  ops: PlanOp[] = []
  private n = 0
  key() {
    return `k:${this.n++}`
  }
  point(c: Click): Ref {
    if (c.pointId) return `id:${c.pointId}`
    const key = this.key()
    this.ops.push({ op: 'point', key, at: c.at })
    return key
  }
  line(a: Ref, b: Ref, construction = false): Ref {
    const key = this.key()
    this.ops.push(construction ? { op: 'line', key, a, b, construction } : { op: 'line', key, a, b })
    return key
  }
  constrain(kind: GeometricConstraint, refs: { kind: 'Point' | 'Line' | 'Arc' | 'Circle'; ref: Ref }[]) {
    this.ops.push({ op: 'constrain', kind, refs })
  }
  /** An arc on new end points at `start` / `end` (CCW, radians). */
  arcOnNewPoints(c: Vec2, r: number, start: number, end: number): Ref {
    const at = (t: number): Vec2 => [c[0] + r * Math.cos(t), c[1] + r * Math.sin(t)]
    const a = this.point({ at: at(start) })
    const b = this.point({ at: at(end) })
    return this.arcOn(a, b, c, r, start, end)
  }
  /** An arc on existing plan points `a` -> `b`, CCW from `start` to `end`. */
  arcOn(a: Ref, b: Ref, c: Vec2, r: number, start: number, end: number): Ref {
    const key = this.key()
    this.ops.push({ op: 'arc', key, a, b, c, r, start, end, ccw: true, large: end - start > Math.PI + 1e-9 })
    return key
  }
  /** A closed loop through `corners`; returns the line keys. */
  loop(corners: Vec2[]): Ref[] {
    const pts = corners.map((at) => this.point({ at }))
    return pts.map((p, i) => this.line(p, pts[(i + 1) % pts.length]))
  }
}

/** A rectangle's corners, counter-clockwise from (x0, y0). */
function rectCorners(x0: number, y0: number, x1: number, y1: number): Vec2[] {
  return [
    [x0, y0],
    [x1, y0],
    [x1, y1],
    [x0, y1],
  ]
}

/** What a tool's clicks build. Empty when the clicks make no shape. */
export function planShape(tool: BenchTool, clicks: Click[], opts: { sides?: number } = {}): PlanOp[] {
  const p = new Planner()
  const at = (i: number) => clicks[i]?.at
  switch (tool) {
    case 'point': {
      if (!clicks[0] || clicks[0].pointId) return []
      p.point(clicks[0])
      return p.ops
    }
    case 'line':
    case 'centerline': {
      const [c0, c1] = clicks
      if (!c0 || !c1) return []
      // A typed end is where the sizes put it: held level / plumb only when
      // it is exactly so, never nudged there.
      const axis = c1.exact
        ? Math.abs(c1.at[1] - c0.at[1]) < EPS
          ? 'Horizontal'
          : Math.abs(c1.at[0] - c0.at[0]) < EPS
            ? 'Vertical'
            : null
        : inferAxis(c0.at, c1.at)
      let end = c1
      // Drawn level / plumb, unless it ends ON an existing point.
      if (axis && !c1.pointId) {
        end = { at: axis === 'Horizontal' ? [c1.at[0], c0.at[1]] : [c0.at[0], c1.at[1]] }
      }
      if (Math.hypot(end.at[0] - c0.at[0], end.at[1] - c0.at[1]) < EPS) return []
      const a = p.point(c0)
      const b = p.point(end)
      const l = p.line(a, b, tool === 'centerline')
      if (axis) p.constrain(axis, [{ kind: 'Line', ref: l }])
      return p.ops
    }
    case 'rectangle':
    case 'center-rectangle': {
      const a = at(0)
      const b = at(1)
      if (!a || !b) return []
      const [x0, y0, x1, y1] =
        tool === 'rectangle'
          ? [a[0], a[1], b[0], b[1]]
          : [2 * a[0] - b[0], 2 * a[1] - b[1], b[0], b[1]]
      if (Math.abs(x1 - x0) < EPS || Math.abs(y1 - y0) < EPS) return []
      const [l0, l1, l2, l3] = p.loop(
        rectCorners(Math.min(x0, x1), Math.min(y0, y1), Math.max(x0, x1), Math.max(y0, y1)),
      )
      p.constrain('Horizontal', [{ kind: 'Line', ref: l0 }])
      p.constrain('Vertical', [{ kind: 'Line', ref: l1 }])
      p.constrain('Horizontal', [{ kind: 'Line', ref: l2 }])
      p.constrain('Vertical', [{ kind: 'Line', ref: l3 }])
      return p.ops
    }
    case 'circle': {
      const c = at(0)
      const e = at(1)
      if (!c || !e) return []
      const r = Math.hypot(e[0] - c[0], e[1] - c[1])
      if (r < EPS) return []
      p.ops.push({ op: 'circle', key: p.key(), c, r })
      return p.ops
    }
    case 'arc3': {
      // Start, end, then a point on the arc.
      const a = at(0)
      const b = at(1)
      const m = at(2)
      if (!a || !b || !m) return []
      const arc = arcThrough(a, m, b)
      if (!arc) return []
      p.arcOnNewPoints(arc.c, arc.r, arc.start, arc.end)
      return p.ops
    }
    case 'arc-center': {
      // Centre, start (sets the radius), then the end direction (CCW).
      const c = at(0)
      const s = at(1)
      const e = at(2)
      if (!c || !s || !e) return []
      const r = Math.hypot(s[0] - c[0], s[1] - c[1])
      if (r < EPS) return []
      const start = norm(Math.atan2(s[1] - c[1], s[0] - c[0]))
      const sweep = norm(Math.atan2(e[1] - c[1], e[0] - c[0]) - start)
      if (sweep < EPS) return []
      p.arcOnNewPoints(c, r, start, start + sweep)
      return p.ops
    }
    case 'polygon': {
      const c = at(0)
      const v = at(1)
      const n = Math.max(3, Math.min(64, Math.round(opts.sides ?? 6)))
      if (!c || !v) return []
      const r = Math.hypot(v[0] - c[0], v[1] - c[1])
      if (r < EPS) return []
      const a0 = Math.atan2(v[1] - c[1], v[0] - c[0])
      const corners: Vec2[] = Array.from({ length: n }, (_, i) => [
        c[0] + r * Math.cos(a0 + (i * TAU) / n),
        c[1] + r * Math.sin(a0 + (i * TAU) / n),
      ])
      const lines = p.loop(corners)
      for (let i = 1; i < lines.length; i++) {
        p.constrain('Equal', [
          { kind: 'Line', ref: lines[0] },
          { kind: 'Line', ref: lines[i] },
        ])
      }
      return p.ops
    }
    case 'slot': {
      // The two end centres, then a point that sets the half-width.
      const a = at(0)
      const b = at(1)
      const w = at(2)
      if (!a || !b || !w) return []
      const len = Math.hypot(b[0] - a[0], b[1] - a[1])
      if (len < EPS) return []
      const ux = (b[0] - a[0]) / len
      const uy = (b[1] - a[1]) / len
      const nx = -uy
      const ny = ux
      const r = Math.abs((w[0] - a[0]) * nx + (w[1] - a[1]) * ny)
      if (r < EPS) return []
      const pa = p.point({ at: [a[0] + nx * r, a[1] + ny * r] })
      const pb = p.point({ at: [b[0] + nx * r, b[1] + ny * r] })
      const qb = p.point({ at: [b[0] - nx * r, b[1] - ny * r] })
      const qa = p.point({ at: [a[0] - nx * r, a[1] - ny * r] })
      const top = p.line(pa, pb)
      const bottom = p.line(qb, qa)
      const dir = Math.atan2(uy, ux)
      // The ends are half circles ON the sides' end points: b's runs CCW
      // from its lower corner to its upper; a's from upper to lower.
      const sb = norm(dir - Math.PI / 2)
      const sa = norm(dir + Math.PI / 2)
      p.arcOn(qb, pb, b, r, sb, sb + Math.PI)
      p.arcOn(pa, qa, a, r, sa, sa + Math.PI)
      p.constrain('Parallel', [
        { kind: 'Line', ref: top },
        { kind: 'Line', ref: bottom },
      ])
      return p.ops
    }
    case 'spline': {
      if (clicks.length < 2) return []
      const pts = clicks.map((c) => p.point(c))
      p.ops.push({ op: 'spline', key: p.key(), points: pts, degree: Math.min(3, pts.length - 1) })
      return p.ops
    }
    case 'select':
    case 'trim':
    case 'extend':
    case 'fillet':
    case 'chamfer':
    case 'mirror':
    case 'circular-pattern':
    case 'dimension':
      return []
  }
}

// ── Sizes while drawing ──────────────────────────────────────────────

/** A size of the shape being drawn, shown at the geometry while it is drawn
 *  (and, typed, what fixes it). */
export interface LiveSize {
  key: 'x' | 'y' | 'length' | 'angle' | 'width' | 'height' | 'diameter' | 'radius'
  value: number
  unit: 'mm' | 'deg'
  /** Where it reads, in sketch units. */
  at: Vec2
  prefix?: string
}

const clean = (v: number) => Number(v.toFixed(6)) + 0
const mid = (a: Vec2, b: Vec2): Vec2 => [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]
const dist = (a: Vec2, b: Vec2) => Math.hypot(b[0] - a[0], b[1] - a[1])
const degreesOf = (a: Vec2, b: Vec2) => clean(((Math.atan2(b[1] - a[1], b[0] - a[0]) * 180) / Math.PI + 360) % 360)

/**
 * The sizes of what `tool` would build from `clicks` and the cursor, where
 * they read (Varun 2026-12-14: "the dimensions are visible even when one is
 * drawing ... not only after its drawn"). The same geometry the preview is
 * drawn from: a line within a few degrees of level reads level. Before the
 * first click, a drawing tool reads the cursor's X and Y.
 */
export function liveSizes(tool: BenchTool, clicks: Click[], cursor: Click | null): LiveSize[] {
  if (!cursor) return []
  const need = TOOL_CLICKS[tool]
  if (tool === 'select' || need === 0) return []
  const c = cursor.at
  if (clicks.length === 0) {
    return [
      { key: 'x', value: clean(c[0]), unit: 'mm', at: c },
      { key: 'y', value: clean(c[1]), unit: 'mm', at: c },
    ]
  }
  const a = clicks[0].at
  const size = (key: LiveSize['key'], value: number, at: Vec2, prefix?: string): LiveSize => ({
    key,
    value: clean(value),
    unit: key === 'angle' ? 'deg' : 'mm',
    at,
    ...(prefix ? { prefix } : {}),
  })
  switch (tool) {
    case 'line':
    case 'centerline':
    case 'spline': {
      const from = clicks[clicks.length - 1].at
      const axis = cursor.pointId ? null : inferAxis(from, c)
      const end: Vec2 = axis === 'Horizontal' ? [c[0], from[1]] : axis === 'Vertical' ? [from[0], c[1]] : c
      return [size('length', dist(from, end), mid(from, end)), size('angle', degreesOf(from, end), from)]
    }
    case 'rectangle':
      return [size('width', Math.abs(c[0] - a[0]), [(a[0] + c[0]) / 2, c[1]]), size('height', Math.abs(c[1] - a[1]), [c[0], (a[1] + c[1]) / 2])]
    case 'center-rectangle':
      return [size('width', 2 * Math.abs(c[0] - a[0]), [a[0], c[1]]), size('height', 2 * Math.abs(c[1] - a[1]), [c[0], a[1]])]
    case 'circle':
      return [size('diameter', 2 * dist(a, c), mid(a, c), 'Ø')]
    case 'polygon':
      return [size('radius', dist(a, c), mid(a, c), 'R')]
    case 'arc-center':
      if (clicks.length === 1) return [size('radius', dist(a, c), mid(a, c), 'R')]
      return [size('angle', (degreesOf(a, c) - degreesOf(a, clicks[1].at) + 360) % 360, a)]
    case 'arc3': {
      if (clicks.length === 1) return [size('length', dist(a, c), mid(a, c))]
      const arc = arcThrough(a, c, clicks[1].at)
      return arc ? [size('radius', arc.r, c, 'R')] : []
    }
    case 'slot': {
      if (clicks.length === 1) return [size('length', dist(a, c), mid(a, c))]
      const b = clicks[1].at
      const len = dist(a, b)
      if (len < EPS) return []
      // Twice the cursor's distance from the slot's axis.
      const off = Math.abs((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / len
      return [size('width', 2 * off, c)]
    }
    default:
      return []
  }
}

/** Sizes typed while drawing, by `LiveSize` key (millimetres, degrees). */
export type TypedSizes = Partial<Record<LiveSize['key'], number>>

/** The sizes that can be typed while `tool` has `placed` clicks: the ones
 *  that fix the click to come. */
export function typeableSizes(tool: BenchTool, placed: number): LiveSize['key'][] {
  if (placed !== 1) return []
  switch (tool) {
    case 'line':
    case 'centerline':
      return ['length', 'angle']
    case 'rectangle':
    case 'center-rectangle':
      return ['width', 'height']
    case 'circle':
      return ['diameter']
    case 'polygon':
    case 'arc-center':
      return ['radius']
    default:
      return []
  }
}

/**
 * Where the next click lands once sizes are typed: a typed size is kept
 * exactly; what is not typed still follows the cursor, which also gives the
 * direction (the side of a rectangle, the way a line points). With nothing
 * typed, the cursor as it is. A typed click is `exact` -- never nudged level
 * -- and never reuses a snapped point.
 */
export function applyTyped(tool: BenchTool, clicks: Click[], cursor: Vec2, typed: TypedSizes): Click {
  const keys = typeableSizes(tool, clicks.length).filter((k) => typed[k] !== undefined)
  if (keys.length === 0) return { at: cursor }
  const a = clicks[0].at
  const dx = cursor[0] - a[0]
  const dy = cursor[1] - a[1]
  const sx = dx < 0 ? -1 : 1
  const sy = dy < 0 ? -1 : 1
  const along = (len: number, ang: number): Vec2 => [a[0] + len * Math.cos(ang), a[1] + len * Math.sin(ang)]
  const toward = Math.hypot(dx, dy) < EPS ? 0 : Math.atan2(dy, dx)
  let at: Vec2
  switch (tool) {
    case 'line':
    case 'centerline': {
      const ang = typed.angle !== undefined ? (typed.angle * Math.PI) / 180 : toward
      at = along(typed.length ?? Math.hypot(dx, dy), ang)
      break
    }
    case 'rectangle':
      at = [a[0] + (typed.width !== undefined ? sx * typed.width : dx), a[1] + (typed.height !== undefined ? sy * typed.height : dy)]
      break
    case 'center-rectangle':
      at = [a[0] + (typed.width !== undefined ? (sx * typed.width) / 2 : dx), a[1] + (typed.height !== undefined ? (sy * typed.height) / 2 : dy)]
      break
    case 'circle':
      at = along((typed.diameter ?? 2 * Math.hypot(dx, dy)) / 2, toward)
      break
    default:
      at = along(typed.radius ?? Math.hypot(dx, dy), toward)
  }
  return { at: [clean(at[0]), clean(at[1])], exact: true }
}

/** Whether a key press starts typing a size, and which: a digit (or a
 *  point, comma or minus) types into the first size not yet held; Tab opens
 *  the first not yet held -- or, all held, the first -- with its value. A
 *  letter stays a tool key; nothing is typed before a shape is started. */
export function typingStart(
  e: { key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean },
  typeable: readonly LiveSize['key'][],
  typed: TypedSizes,
): { key: LiveSize['key']; text: string } | null {
  if (typeable.length === 0 || e.ctrlKey || e.metaKey || e.altKey) return null
  const open = typeable.find((k) => typed[k] === undefined)
  if (/^[0-9.,-]$/.test(e.key)) return { key: open ?? typeable[0], text: e.key }
  if (e.key === 'Tab') {
    const key = open ?? typeable[0]
    const held = typed[key]
    return { key, text: held !== undefined ? String(held) : '' }
  }
  return null
}

/** A typed size's text as a number, or null when it is not one (a size is
 *  above zero; an angle may be anything). A comma reads as a point. */
export function parseTyped(key: LiveSize['key'], text: string): number | null {
  const t = text.trim().replace(',', '.')
  if (t === '') return null
  const v = Number(t)
  if (!Number.isFinite(v)) return null
  return key === 'angle' ? v : v > 0 ? v : null
}

/** What a key does while a size is open, wherever the focus is (a key typed
 *  between one size's box closing and the next taking the focus must not be
 *  lost): digits, a point, comma or minus and Backspace edit the text; Tab
 *  moves on (Shift+Tab back); Enter places the shape; Esc stops typing. */
export function typedKey(
  key: string,
  text: string,
  shift: boolean,
): { kind: 'text'; text: string } | { kind: 'next'; back: boolean } | { kind: 'place' } | { kind: 'stop' } | null {
  if (/^[0-9.,-]$/.test(key)) return { kind: 'text', text: text + key }
  if (key === 'Backspace') return { kind: 'text', text: text.slice(0, -1) }
  if (key === 'Tab') return { kind: 'next', back: shift }
  if (key === 'Enter') return { kind: 'place' }
  if (key === 'Escape') return { kind: 'stop' }
  return null
}

/** The dimensions typed sizes leave on the shape `plan` builds: a line's
 *  length, a rectangle's width (its first, level side) and height (its
 *  second), a circle's diameter. Refs are the plan's keys. */
export function typedDimensions(
  tool: BenchTool,
  plan: PlanOp[],
  typed: TypedSizes,
): { kind: 'Length' | 'Diameter' | 'Radius'; ref: { Line: Ref } | { Circle: Ref }; value: number }[] {
  const lines = plan.filter((o) => o.op === 'line').map((o) => o.key)
  const circle = plan.find((o) => o.op === 'circle')?.key
  const out: ReturnType<typeof typedDimensions> = []
  switch (tool) {
    case 'line':
    case 'centerline':
      if (typed.length !== undefined && lines[0]) out.push({ kind: 'Length', ref: { Line: lines[0] }, value: typed.length })
      break
    case 'rectangle':
    case 'center-rectangle':
      if (typed.width !== undefined && lines[0]) out.push({ kind: 'Length', ref: { Line: lines[0] }, value: typed.width })
      if (typed.height !== undefined && lines[1]) out.push({ kind: 'Length', ref: { Line: lines[1] }, value: typed.height })
      break
    case 'circle':
      if (typed.diameter !== undefined && circle) out.push({ kind: 'Diameter', ref: { Circle: circle }, value: typed.diameter })
      break
  }
  return out
}

/** A size tag's screen point (px from the view's top left), kept inside the
 *  part of the view a person sees: `right` px are covered by a docked panel;
 *  the tag keeps 60 px from the sides and 30 px from the top and bottom, so
 *  a shape running past the view still shows the size being typed. */
export function keepInView(p: readonly [number, number], view: { width: number; height: number }, cover: { right: number }): [number, number] {
  const x = Math.min(Math.max(p[0], 60), view.width - cover.right - 60)
  const y = Math.min(Math.max(p[1], 30), view.height - 30)
  return [x, y]
}

// ── Snapping ─────────────────────────────────────────────────────────

export type SnapKind = 'endpoint' | 'midpoint' | 'center' | 'origin' | 'axis' | 'grid' | 'none'

export interface SnapTarget {
  at: Vec2
  kind: Exclude<SnapKind, 'axis' | 'grid' | 'none'>
  /** The point entity, when the target IS one (a click there reuses it). */
  pointId?: string
}

/** The grid step a sketch snaps to: the minor step of the grid drawn on
 *  screen (`lib/grid-rule` gridStep, from the view's half height), so a
 *  click lands on a line the person can see -- a fixed 1 mm step was a
 *  fraction of a pixel at a normal zoom and read as no snapping (Varun
 *  2026-12-14). 0 when grid snapping is off. */
export function sketchSnapStep(halfHeight: number, on: boolean): number {
  return on ? gridStep(halfHeight).minor : 0
}

const onGrid = (v: number, g: number) => (g > 0 ? Math.round(v / g) * g : v)

/** Where a cursor lands: the nearest target within `reach`; else, with
 *  `axes`, the origin or a grid step along the X or Y axis; else the grid
 *  (`grid` = 0 turns grid snapping off). */
export function snap(
  cursor: Vec2,
  targets: SnapTarget[],
  opts: { reach: number; grid: number; axes?: boolean },
): Click & { kind: SnapKind } {
  let best: SnapTarget | null = null
  let bestD = opts.reach
  for (const t of targets) {
    const d = Math.hypot(t.at[0] - cursor[0], t.at[1] - cursor[1])
    // Points first: an end point beats a midpoint at the same distance.
    if (d < bestD || (best && d === bestD && t.kind === 'endpoint')) {
      best = t
      bestD = d
    }
  }
  if (best) return { at: best.at, kind: best.kind, ...(best.pointId ? { pointId: best.pointId } : {}) }
  const g = opts.grid
  if (opts.axes) {
    const [x, y] = cursor
    if (Math.hypot(x, y) < opts.reach) return { at: [0, 0], kind: 'origin' }
    const nearX = Math.abs(y) < opts.reach
    const nearY = Math.abs(x) < opts.reach
    if (nearX && (!nearY || Math.abs(y) <= Math.abs(x))) return { at: [onGrid(x, g) + 0, 0], kind: 'axis' }
    if (nearY) return { at: [0, onGrid(y, g) + 0], kind: 'axis' }
  }
  if (g > 0) return { at: [onGrid(cursor[0], g), onGrid(cursor[1], g)], kind: 'grid' }
  return { at: cursor, kind: 'none' }
}

/**
 * The marker for a snap of `kind` at `at`, `r` across from its middle (the
 * caller passes a few screen pixels' worth): polylines in sketch units.
 * Each kind has its own shape, as established sketchers draw them: a square
 * on an end point, a triangle on a midpoint, a ring with a dot on a centre,
 * a ring with a cross at the origin, a diamond on an axis, a small cross on
 * a grid crossing. A free cursor has none.
 */
export function snapGlyph(kind: SnapKind, at: Vec2, r: number): Vec2[][] {
  const [x, y] = at
  const ring = (rr: number, n = 20): Vec2[] =>
    Array.from({ length: n + 1 }, (_, i) => {
      const t = (i / n) * TAU
      return [x + rr * Math.cos(t), y + rr * Math.sin(t)] as Vec2
    })
  switch (kind) {
    case 'endpoint':
      return [[[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r], [x - r, y - r]]]
    case 'midpoint':
      return [[[x - r, y - r * 0.8], [x + r, y - r * 0.8], [x, y + r], [x - r, y - r * 0.8]]]
    case 'center':
      return [ring(r), ring(r * 0.25, 8)]
    case 'origin':
      return [ring(r), [[x - r * 1.4, y], [x + r * 1.4, y]], [[x, y - r * 1.4], [x, y + r * 1.4]]]
    case 'axis':
      return [[[x - r, y], [x, y + r], [x + r, y], [x, y - r], [x - r, y]]]
    case 'grid':
      return [[[x - r * 0.6, y], [x + r * 0.6, y]], [[x, y - r * 0.6], [x, y + r * 0.6]]]
    case 'none':
      return []
  }
}

/** Snap while a point is dragged: everything but the point itself. The
 *  sketch redraws during the drag, so the point sits where the last answer
 *  put it, just behind the cursor -- snapping onto it would stall the drag. */
export function snapWhileDragging(
  cursor: Vec2,
  targets: SnapTarget[],
  draggedPointId: string,
  opts: { reach: number; grid: number },
): Click & { kind: SnapKind } {
  return snap(
    cursor,
    targets.filter((t) => t.pointId !== draggedPointId),
    opts,
  )
}

/** Snap targets of a sketch: points, line midpoints, circle / arc centres. */
export function snapTargets(s: CSketchSummary): SnapTarget[] {
  const out: SnapTarget[] = []
  for (const p of s.points) out.push({ at: [p.x, p.y], kind: 'endpoint', pointId: p.id })
  for (const l of s.lines) {
    if ('Segment' in l.geometry) {
      const { start, end } = l.geometry.Segment
      out.push({ at: [(start.x + end.x) / 2, (start.y + end.y) / 2], kind: 'midpoint' })
    }
  }
  for (const c of s.circles) out.push({ at: [c.cx, c.cy], kind: 'center' })
  for (const a of s.arcs ?? []) out.push({ at: [a.cx, a.cy], kind: 'center' })
  return out
}

// ── Drawing and picking ──────────────────────────────────────────────

export interface EntityPath {
  ref: EntityRef
  pts: Vec2[]
  construction: boolean
}

const SEGMENTS = 64

function arcPts(cx: number, cy: number, r: number, a0: number, a1: number): Vec2[] {
  const n = Math.max(8, Math.ceil((SEGMENTS * Math.abs(a1 - a0)) / TAU))
  return Array.from({ length: n + 1 }, (_, i) => {
    const t = a0 + ((a1 - a0) * i) / n
    return [cx + r * Math.cos(t), cy + r * Math.sin(t)] as Vec2
  })
}

/** de Boor evaluation of a (rational) B-spline at u. */
function deBoor(degree: number, knots: number[], cps: Vec2[], w: number[] | null, u: number): Vec2 {
  const n = cps.length - 1
  let k = degree
  while (k < n && u >= knots[k + 1]) k++
  const d: [number, number, number][] = []
  for (let j = 0; j <= degree; j++) {
    const i = k - degree + j
    const wi = w ? w[i] : 1
    d.push([cps[i][0] * wi, cps[i][1] * wi, wi])
  }
  for (let r = 1; r <= degree; r++) {
    for (let j = degree; j >= r; j--) {
      const i = k - degree + j
      const den = knots[i + degree - r + 1] - knots[i]
      const a = den === 0 ? 0 : (u - knots[i]) / den
      d[j] = [
        (1 - a) * d[j - 1][0] + a * d[j][0],
        (1 - a) * d[j - 1][1] + a * d[j][1],
        (1 - a) * d[j - 1][2] + a * d[j][2],
      ]
    }
  }
  const [x, y, ww] = d[degree]
  return [x / ww, y / ww]
}

/** A drawn path for every curve in the sketch (points are drawn as dots). */
export function entityPaths(s: CSketchSummary): EntityPath[] {
  const out: EntityPath[] = []
  for (const l of s.lines) {
    if (!('Segment' in l.geometry)) continue
    const { start, end } = l.geometry.Segment
    out.push({ ref: { Line: l.id }, pts: [[start.x, start.y], [end.x, end.y]], construction: l.is_construction })
  }
  for (const c of s.circles) {
    out.push({ ref: { Circle: c.id }, pts: arcPts(c.cx, c.cy, c.radius, 0, TAU), construction: c.is_construction })
  }
  for (const a of s.arcs ?? []) {
    const sweep = a.ccw ? norm(a.end_angle - a.start_angle) || TAU : -(norm(a.start_angle - a.end_angle) || TAU)
    out.push({
      ref: { Arc: a.id },
      pts: arcPts(a.cx, a.cy, a.radius, a.start_angle, a.start_angle + sweep),
      construction: a.is_construction,
    })
  }
  for (const r of s.rectangles ?? []) {
    const c = Math.cos(r.rotation)
    const sn = Math.sin(r.rotation)
    const corner = (u: number, v: number): Vec2 => [r.cx + u * c - v * sn, r.cy + u * sn + v * c]
    const w = r.width / 2
    const h = r.height / 2
    out.push({
      ref: { Rectangle: r.id },
      pts: [corner(-w, -h), corner(w, -h), corner(w, h), corner(-w, h), corner(-w, -h)],
      construction: r.is_construction,
    })
  }
  for (const e of s.ellipses ?? []) {
    const c = Math.cos(e.rotation)
    const sn = Math.sin(e.rotation)
    const pts: Vec2[] = Array.from({ length: SEGMENTS + 1 }, (_, i) => {
      const t = (i * TAU) / SEGMENTS
      const u = e.semi_major * Math.cos(t)
      const v = e.semi_minor * Math.sin(t)
      return [e.cx + u * c - v * sn, e.cy + u * sn + v * c]
    })
    out.push({ ref: { Ellipse: e.id }, pts, construction: e.is_construction })
  }
  for (const pl of s.polylines ?? []) {
    const pts = pl.vertices.map((v) => [v[0], v[1]] as Vec2)
    if (pl.closed && pts.length > 0) pts.push(pts[0])
    out.push({ ref: { Polyline: pl.id }, pts, construction: pl.is_construction })
  }
  for (const sp of s.splines ?? []) {
    const cps = sp.control_points.map((c) => [c[0], c[1]] as Vec2)
    const k = sp.knots
    if (cps.length < 2 || k.length !== cps.length + sp.degree + 1) continue
    const u0 = k[sp.degree]
    const u1 = k[cps.length]
    const pts = Array.from({ length: SEGMENTS + 1 }, (_, i) =>
      deBoor(sp.degree, k, cps, sp.weights, Math.min(u0 + ((u1 - u0) * i) / SEGMENTS, u1 - 1e-12)),
    )
    pts[SEGMENTS] = cps[cps.length - 1]
    out.push({ ref: { Spline: sp.id }, pts, construction: sp.is_construction })
  }
  return out
}

function segDist(p: Vec2, a: Vec2, b: Vec2): number {
  const dx = b[0] - a[0]
  const dy = b[1] - a[1]
  const L = dx * dx + dy * dy
  const t = L === 0 ? 0 : Math.max(0, Math.min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / L))
  return Math.hypot(p[0] - (a[0] + t * dx), p[1] - (a[1] + t * dy))
}

/** What a click hits: a point first (within reach), else the nearest curve. */
export function pickEntity(cursor: Vec2, paths: EntityPath[], s: CSketchSummary, reach: number): EntityRef | null {
  let best: EntityRef | null = null
  let bestD = reach
  for (const p of s.points) {
    const d = Math.hypot(p.x - cursor[0], p.y - cursor[1])
    if (d <= bestD) {
      best = { Point: p.id }
      bestD = d
    }
  }
  if (best) return best
  for (const path of paths) {
    for (let i = 1; i < path.pts.length; i++) {
      const d = segDist(cursor, path.pts[i - 1], path.pts[i])
      if (d <= bestD) {
        best = path.ref
        bestD = d
      }
    }
  }
  return best
}

/** What a click would pick, for the hover highlight: with a tool that picks
 *  (select, dimension, the modify tools), the entity under the cursor; while
 *  drawing, nothing (the snap marker says what a click lands on). */
export function hoverPick(
  tool: BenchTool,
  cursor: Vec2,
  paths: EntityPath[],
  s: CSketchSummary,
  reach: number,
): EntityRef | null {
  if (tool !== 'select' && tool !== 'dimension' && !PICK_TOOLS.has(tool)) return null
  return pickEntity(cursor, paths, s, reach)
}

/** Two references to the same entity? */
export function sameRef(a: EntityRef, b: EntityRef): boolean {
  const [ka, va] = Object.entries(a)[0]
  const [kb, vb] = Object.entries(b)[0]
  return ka === kb && va === vb
}

/** A plan as drawable paths: the rubber band while drawing, and the shape
 *  shown at once while the server builds it. `known` places existing
 *  points (`id:<uuid>` references) by id. */
export function planPaths(plan: PlanOp[], known: Map<string, Vec2>): Vec2[][] {
  const at = new Map<string, Vec2>()
  for (const op of plan) if (op.op === 'point') at.set(op.key, op.at)
  const where = (ref: Ref): Vec2 | undefined => (ref.startsWith('id:') ? known.get(ref.slice(3)) : at.get(ref))
  const out: Vec2[][] = []
  for (const op of plan) {
    if (op.op === 'line') {
      const a = where(op.a)
      const b = where(op.b)
      if (a && b) out.push([a, b])
    } else if (op.op === 'circle') {
      out.push(arcPts(op.c[0], op.c[1], op.r, 0, TAU))
    } else if (op.op === 'arc') {
      out.push(arcPts(op.c[0], op.c[1], op.r, op.start, op.end))
    } else if (op.op === 'spline') {
      // The control polygon: the curve itself is the server's to evaluate.
      const pts = op.points.map(where).filter((p): p is Vec2 => p !== undefined)
      if (pts.length >= 2) out.push(pts)
    }
  }
  return out
}

/** The freedom chip: the solver's VERDICT (`status`), never the raw
 *  pre-constraint count; nothing for an empty sketch. */
export function freedomLabel(
  dof: { status: { kind: string; dofs?: number; conflicting_constraints?: number } } | null,
  empty: boolean,
): { text: string; tone: 'free' | 'done' | 'conflict' } | null {
  if (!dof || empty) return null
  const s = dof.status
  if (s.kind === 'fully_constrained') return { text: 'Fully defined', tone: 'done' }
  if (s.kind === 'over_constrained') return { text: `${s.conflicting_constraints ?? 0} conflicting`, tone: 'conflict' }
  return { text: `${s.dofs ?? 0} free`, tone: 'free' }
}

// ── Constraints, dimensions, crossings, modify (slice 2) ──────────────

type Kind = 'Point' | 'Line' | 'Arc' | 'Circle' | 'Rectangle' | 'Ellipse' | 'Spline' | 'Polyline'
const kindOf = (r: EntityRef): Kind => Object.keys(r)[0] as Kind
const idOf = (r: EntityRef): string => Object.values(r)[0] as string
const isRound = (k: Kind) => k === 'Arc' || k === 'Circle'

/** A constraint the selection can take, with its entities in the order
 *  the solver reads them. */
export interface ConstraintOffer {
  kind: GeometricConstraint
  entities: EntityRef[]
}

/** The constraints that fit what is selected (Varun 2026-11-14: "there is
 *  no way to constraint two lines"). */
export function constraintsFor(sel: EntityRef[]): ConstraintOffer[] {
  const pts = sel.filter((r) => kindOf(r) === 'Point')
  const lines = sel.filter((r) => kindOf(r) === 'Line')
  const rounds = sel.filter((r) => isRound(kindOf(r)))
  const offer = (kind: GeometricConstraint, entities: EntityRef[]): ConstraintOffer => ({ kind, entities })
  if (sel.length === 1 && lines.length === 1) return [offer('Horizontal', sel), offer('Vertical', sel)]
  if (sel.length === 2) {
    if (lines.length === 2) return [offer('Parallel', lines), offer('Perpendicular', lines), offer('Equal', lines)]
    if (pts.length === 2) return [offer('Coincident', pts)]
    if (pts.length === 1 && lines.length === 1) {
      return [offer('PointOnCurve', [pts[0], lines[0]]), offer('Midpoint', [pts[0], lines[0]])]
    }
    if (pts.length === 1 && rounds.length === 1) return [offer('PointOnCurve', [pts[0], rounds[0]])]
    if (lines.length === 1 && rounds.length === 1) return [offer('Tangent', [rounds[0], lines[0]])]
    if (rounds.length === 2) return [offer('Concentric', rounds), offer('Equal', rounds), offer('Tangent', rounds)]
  }
  if (sel.length === 3 && pts.length === 2 && lines.length === 1) return [offer('Symmetric', [pts[0], pts[1], lines[0]])]
  return []
}

/** What Smart Dimension measures for a selection, and its size now. */
export interface DimensionOffer {
  kind: 'Length' | 'Distance' | 'Diameter' | 'Radius' | 'Angle'
  entities: EntityRef[]
  value: number
  unit: 'mm' | 'deg'
}

function segOf(s: CSketchSummary, id: string): [Vec2, Vec2] | null {
  const l = s.lines.find((x) => x.id === id)
  if (!l || !('Segment' in l.geometry)) return null
  const { start, end } = l.geometry.Segment
  return [
    [start.x, start.y],
    [end.x, end.y],
  ]
}

/** The sketch's origin point -- a point at 0,0, a fixed one first -- or
 *  null when it has none yet (the dimension tool makes one when the origin
 *  is picked). */
export function originPointOf(s: CSketchSummary): string | null {
  const at0 = s.points.filter((p) => Math.abs(p.x) < 1e-9 && Math.abs(p.y) < 1e-9)
  return (at0.find((p) => p.is_fixed) ?? at0[0])?.id ?? null
}

export function dimensionFor(sel: EntityRef[], s: CSketchSummary): DimensionOffer | null {
  if (sel.length === 1) {
    const r = sel[0]
    const k = kindOf(r)
    if (k === 'Line') {
      const g = segOf(s, idOf(r))
      if (!g) return null
      return { kind: 'Length', entities: sel, value: Math.hypot(g[1][0] - g[0][0], g[1][1] - g[0][1]), unit: 'mm' }
    }
    if (k === 'Circle') {
      const c = s.circles.find((x) => x.id === idOf(r))
      return c ? { kind: 'Diameter', entities: sel, value: 2 * c.radius, unit: 'mm' } : null
    }
    if (k === 'Arc') {
      const a = (s.arcs ?? []).find((x) => x.id === idOf(r))
      return a ? { kind: 'Radius', entities: sel, value: a.radius, unit: 'mm' } : null
    }
    return null
  }
  if (sel.length === 2) {
    const ks = sel.map(kindOf)
    if (ks[0] === 'Point' && ks[1] === 'Point') {
      const p = s.points.find((x) => x.id === idOf(sel[0]))
      const q = s.points.find((x) => x.id === idOf(sel[1]))
      return p && q ? { kind: 'Distance', entities: sel, value: Math.hypot(q.x - p.x, q.y - p.y), unit: 'mm' } : null
    }
    if (ks[0] === 'Line' && ks[1] === 'Line') {
      const a = segOf(s, idOf(sel[0]))
      const b = segOf(s, idOf(sel[1]))
      if (!a || !b) return null
      const ang = (g: [Vec2, Vec2]) => Math.atan2(g[1][1] - g[0][1], g[1][0] - g[0][0])
      let d = Math.abs(ang(a) - ang(b)) % Math.PI
      if (d > Math.PI / 2) d = Math.PI - d
      return { kind: 'Angle', entities: sel, value: (d * 180) / Math.PI, unit: 'deg' }
    }
    const pi = ks.indexOf('Point')
    const li = ks.indexOf('Line')
    if (pi >= 0 && li >= 0) {
      const p = s.points.find((x) => x.id === idOf(sel[pi]))
      const g = segOf(s, idOf(sel[li]))
      if (!p || !g) return null
      const dx = g[1][0] - g[0][0]
      const dy = g[1][1] - g[0][1]
      const dist = Math.abs((p.x - g[0][0]) * dy - (p.y - g[0][1]) * dx) / Math.hypot(dx, dy)
      return { kind: 'Distance', entities: [sel[pi], sel[li]], value: dist, unit: 'mm' }
    }
  }
  return null
}

// Crossings and overlaps

type SegCurve = { ref: EntityRef; kind: 'seg'; a: Vec2; b: Vec2 }
type CircCurve = { ref: EntityRef; kind: 'circ'; c: Vec2; r: number; a0: number; sweep: number }
type Curve = SegCurve | CircCurve

/** The PROFILE curves (construction geometry forms no profile). */
function curvesOf(s: CSketchSummary): Curve[] {
  const out: Curve[] = []
  for (const l of s.lines) {
    if (!('Segment' in l.geometry) || l.is_construction) continue
    const { start, end } = l.geometry.Segment
    out.push({ ref: { Line: l.id }, kind: 'seg', a: [start.x, start.y], b: [end.x, end.y] })
  }
  for (const c of s.circles) {
    if (!c.is_construction) out.push({ ref: { Circle: c.id }, kind: 'circ', c: [c.cx, c.cy], r: c.radius, a0: 0, sweep: TAU })
  }
  for (const a of s.arcs ?? []) {
    if (a.is_construction) continue
    const sweep = a.ccw ? norm(a.end_angle - a.start_angle) || TAU : norm(a.start_angle - a.end_angle) || TAU
    const a0 = a.ccw ? a.start_angle : a.end_angle
    out.push({ ref: { Arc: a.id }, kind: 'circ', c: [a.cx, a.cy], r: a.radius, a0: norm(a0), sweep })
  }
  // A spline as its drawn pieces: crossings with it are marked (the kernel
  // finds them exactly when Trim cuts there).
  for (const p of entityPaths({ ...s, lines: [], circles: [], arcs: [], rectangles: [], ellipses: [], polylines: [] })) {
    if (p.construction) continue
    for (let i = 1; i < p.pts.length; i++) out.push({ ref: p.ref, kind: 'seg', a: p.pts[i - 1], b: p.pts[i] })
  }
  return out
}

const TOL = 1e-6

function segParam(a: Vec2, b: Vec2, p: Vec2): number {
  const dx = b[0] - a[0]
  const dy = b[1] - a[1]
  return ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)
}

function onArc(c: CircCurve, p: Vec2): boolean {
  if (c.sweep >= TAU - 1e-9) return true
  return norm(Math.atan2(p[1] - c.c[1], p[0] - c.c[0]) - c.a0) <= c.sweep + 1e-9
}

function carrierHits(x: Curve, y: Curve): Vec2[] {
  if (x.kind === 'seg' && y.kind === 'seg') {
    const d1: Vec2 = [x.b[0] - x.a[0], x.b[1] - x.a[1]]
    const d2: Vec2 = [y.b[0] - y.a[0], y.b[1] - y.a[1]]
    const cr = d1[0] * d2[1] - d1[1] * d2[0]
    if (Math.abs(cr) < 1e-12) return []
    const t = ((y.a[0] - x.a[0]) * d2[1] - (y.a[1] - x.a[1]) * d2[0]) / cr
    return [[x.a[0] + t * d1[0], x.a[1] + t * d1[1]]]
  }
  if (x.kind === 'circ' && y.kind === 'seg') return carrierHits(y, x)
  if (x.kind === 'seg' && y.kind === 'circ') {
    const d: Vec2 = [x.b[0] - x.a[0], x.b[1] - x.a[1]]
    const f: Vec2 = [x.a[0] - y.c[0], x.a[1] - y.c[1]]
    const A = d[0] * d[0] + d[1] * d[1]
    const B = 2 * (f[0] * d[0] + f[1] * d[1])
    const C = f[0] * f[0] + f[1] * f[1] - y.r * y.r
    const disc = B * B - 4 * A * C
    if (disc < 0) return []
    const sq = Math.sqrt(disc)
    return [(-B - sq) / (2 * A), (-B + sq) / (2 * A)].map((t) => [x.a[0] + t * d[0], x.a[1] + t * d[1]] as Vec2)
  }
  if (x.kind === 'circ' && y.kind === 'circ') {
    const dx = y.c[0] - x.c[0]
    const dy = y.c[1] - x.c[1]
    const d = Math.hypot(dx, dy)
    if (d < 1e-12 || d > x.r + y.r || d < Math.abs(x.r - y.r)) return []
    const a = (x.r * x.r - y.r * y.r + d * d) / (2 * d)
    const h = Math.sqrt(Math.max(0, x.r * x.r - a * a))
    const mx = x.c[0] + (a * dx) / d
    const my = x.c[1] + (a * dy) / d
    return [
      [mx + (h * dy) / d, my - (h * dx) / d],
      [mx - (h * dy) / d, my + (h * dx) / d],
    ]
  }
  return []
}

function within(c: Curve, p: Vec2): boolean {
  if (c.kind === 'seg') {
    const t = segParam(c.a, c.b, p)
    return t > -TOL && t < 1 + TOL
  }
  return onArc(c, p)
}

function isEnd(c: Curve, p: Vec2): boolean {
  const near = (q: Vec2) => Math.hypot(p[0] - q[0], p[1] - q[1]) < 1e-6
  if (c.kind === 'seg') return near(c.a) || near(c.b)
  if (c.sweep >= TAU - 1e-9) return false
  const at = (ang: number): Vec2 => [c.c[0] + c.r * Math.cos(ang), c.c[1] + c.r * Math.sin(ang)]
  return near(at(c.a0)) || near(at(c.a0 + c.sweep))
}

/** Where two curves CROSS (not where they meet end to end): shown on the
 *  sketch, snappable, and where Trim cuts. */
export function crossings(s: CSketchSummary): { at: Vec2; refs: [EntityRef, EntityRef] }[] {
  const cs = curvesOf(s)
  const out: { at: Vec2; refs: [EntityRef, EntityRef] }[] = []
  for (let i = 0; i < cs.length; i++) {
    for (let j = i + 1; j < cs.length; j++) {
      // Pieces of one spline meet end to end: not crossings.
      if (sameRef(cs[i].ref, cs[j].ref)) continue
      for (const p of carrierHits(cs[i], cs[j])) {
        if (!within(cs[i], p) || !within(cs[j], p)) continue
        if (isEnd(cs[i], p) && isEnd(cs[j], p)) continue
        // A crossing at a spline piece joint is found by both pieces.
        if (out.some((q) => Math.hypot(q.at[0] - p[0], q.at[1] - p[1]) < 1e-6)) continue
        out.push({ at: p, refs: [cs[i].ref, cs[j].ref] })
      }
    }
  }
  return out
}

/** Curves lying ON each other (collinear overlapping lines, coincident
 *  circles / arcs) -- a profile cannot be closed through them. */
export function overlaps(s: CSketchSummary): [EntityRef, EntityRef][] {
  const cs = curvesOf(s)
  const out: [EntityRef, EntityRef][] = []
  for (let i = 0; i < cs.length; i++) {
    for (let j = i + 1; j < cs.length; j++) {
      const x = cs[i]
      const y = cs[j]
      if (sameRef(x.ref, y.ref)) continue
      if (x.kind === 'seg' && y.kind === 'seg') {
        const d: Vec2 = [x.b[0] - x.a[0], x.b[1] - x.a[1]]
        const L = Math.hypot(d[0], d[1])
        const off = (p: Vec2) => Math.abs((p[0] - x.a[0]) * d[1] - (p[1] - x.a[1]) * d[0]) / L
        if (off(y.a) > 1e-6 || off(y.b) > 1e-6) continue
        const t0 = segParam(x.a, x.b, y.a)
        const t1 = segParam(x.a, x.b, y.b)
        const lo = Math.max(0, Math.min(t0, t1))
        const hi = Math.min(1, Math.max(t0, t1))
        if ((hi - lo) * L > 1e-6) out.push([x.ref, y.ref])
      } else if (x.kind === 'circ' && y.kind === 'circ') {
        if (Math.hypot(x.c[0] - y.c[0], x.c[1] - y.c[1]) < 1e-6 && Math.abs(x.r - y.r) < 1e-6) out.push([x.ref, y.ref])
      }
    }
  }
  return out
}

/** The curve a line end runs into when extended forward, or null. */
export function extendBoundary(lineId: string, end: 'start' | 'end', s: CSketchSummary): EntityRef | null {
  const g = segOf(s, lineId)
  if (!g) return null
  const [from, tip] = end === 'end' ? [g[0], g[1]] : [g[1], g[0]]
  const ray: Curve = { ref: { Line: lineId }, kind: 'seg', a: from, b: tip }
  let best: EntityRef | null = null
  let bestT = Infinity
  for (const c of curvesOf(s)) {
    if (kindOf(c.ref) === 'Line' && idOf(c.ref) === lineId) continue
    for (const p of carrierHits(ray, c)) {
      const t = segParam(from, tip, p)
      if (t > 1 + 1e-9 && within(c, p) && t < bestT) {
        bestT = t
        best = c.ref
      }
    }
  }
  return best
}

/** A sketch corner: a point where exactly two lines meet (fillet / chamfer). */
export function isCorner(pointId: string, s: CSketchSummary): boolean {
  return s.lines.filter((l) => l.endpoints && (l.endpoints[0] === pointId || l.endpoints[1] === pointId)).length === 2
}

/** Which end of a line a click is nearer. */
export function nearerEnd(lineId: string, pick: Vec2, s: CSketchSummary): 'start' | 'end' | null {
  const g = segOf(s, lineId)
  if (!g) return null
  const d0 = Math.hypot(pick[0] - g[0][0], pick[1] - g[0][1])
  const d1 = Math.hypot(pick[0] - g[1][0], pick[1] - g[1][1])
  return d0 <= d1 ? 'start' : 'end'
}

/** What a dimension measures, laid out on the sketch plane so it can be
 *  DRAWN (`lib/dimension-draw.ts`): a length or distance runs from `a` to
 *  `b`; a diameter or radius leads from `rim` of a circle round `centre`. */
export type DimensionGeometry = { kind: 'linear'; a: Vec2; b: Vec2 } | { kind: 'leader'; centre: Vec2; rim: Vec2 }

/** The foot of the perpendicular from `p` onto the line through `g`. */
function footOn(p: Vec2, g: [Vec2, Vec2]): Vec2 | null {
  const dx = g[1][0] - g[0][0]
  const dy = g[1][1] - g[0][1]
  const len2 = dx * dx + dy * dy
  if (!(len2 > 1e-18)) return null
  const t = ((p[0] - g[0][0]) * dx + (p[1] - g[0][1]) * dy) / len2
  return [g[0][0] + t * dx, g[0][1] + t * dy]
}

/**
 * Where a dimension of `kind` on `entities` is drawn, or `null` when it is
 * not drawn as lines (an angle, a coordinate, a zero distance, an entity
 * the summary no longer has) -- those stay a value tag.
 */
export function dimensionGeometry(kind: string, entities: EntityRef[], s: CSketchSummary): DimensionGeometry | null {
  const point = (r: EntityRef): Vec2 | null => {
    if (kindOf(r) !== 'Point') return null
    const p = s.points.find((x) => x.id === idOf(r))
    return p ? [p.x, p.y] : null
  }
  const line = (r: EntityRef): [Vec2, Vec2] | null => (kindOf(r) === 'Line' ? segOf(s, idOf(r)) : null)
  const linear = (a: Vec2 | null, b: Vec2 | null): DimensionGeometry | null =>
    a && b && Math.hypot(b[0] - a[0], b[1] - a[1]) > 1e-9 ? { kind: 'linear', a, b } : null

  switch (kind) {
    case 'Length': {
      const g = entities[0] && line(entities[0])
      return g ? linear(g[0], g[1]) : null
    }
    case 'Distance': {
      if (entities.length < 2) return null
      const [r0, r1] = entities
      const p0 = point(r0)
      const p1 = point(r1)
      if (p0 && p1) return linear(p0, p1)
      const l0 = line(r0)
      const l1 = line(r1)
      if (p0 && l1) return linear(p0, footOn(p0, l1))
      if (l0 && p1) return linear(p1, footOn(p1, l0))
      if (l0 && l1) {
        const mid: Vec2 = [(l0[0][0] + l0[1][0]) / 2, (l0[0][1] + l0[1][1]) / 2]
        return linear(mid, footOn(mid, l1))
      }
      return null
    }
    case 'Diameter':
    case 'Radius': {
      const r = entities[0]
      if (!r) return null
      const id = idOf(r)
      if (kindOf(r) === 'Circle') {
        const c = s.circles.find((x) => x.id === id)
        if (!c) return null
        return { kind: 'leader', centre: [c.cx, c.cy], rim: [c.cx + c.radius * Math.SQRT1_2, c.cy + c.radius * Math.SQRT1_2] }
      }
      if (kindOf(r) === 'Arc') {
        const a = (s.arcs ?? []).find((x) => x.id === id)
        if (!a) return null
        // The middle of the arc on the side it actually runs.
        const sweep = a.ccw ? norm(a.end_angle - a.start_angle) || TAU : -(norm(a.start_angle - a.end_angle) || TAU)
        const mid = a.start_angle + sweep / 2
        return { kind: 'leader', centre: [a.cx, a.cy], rim: [a.cx + a.radius * Math.cos(mid), a.cy + a.radius * Math.sin(mid)] }
      }
      return null
    }
    default:
      return null
  }
}

/** The middle of the drawn sketch (its non-construction points): the side
 *  a dimension stands away from. `null` for a sketch with no points. */
export function sketchCentroid(s: CSketchSummary): Vec2 | null {
  const pts = s.points.filter((p) => !p.is_construction)
  if (pts.length === 0) return null
  return [pts.reduce((t, p) => t + p.x, 0) / pts.length, pts.reduce((t, p) => t + p.y, 0) / pts.length]
}

/** Where a constraint's mark sits (`anchorOf`) and which way is out from
 *  its curve: along a line (`along`), or out from a round's `centre`. */
export function markFrame(entities: EntityRef[], s: CSketchSummary): { at: Vec2; along: Vec2 | null; centre: Vec2 | null } | null {
  const at = anchorOf(entities, s)
  if (!at) return null
  for (const r of entities) {
    const id = idOf(r)
    switch (kindOf(r)) {
      case 'Line': {
        const g = segOf(s, id)
        if (g) return { at, along: [g[1][0] - g[0][0], g[1][1] - g[0][1]], centre: null }
        break
      }
      case 'Circle': {
        const c = s.circles.find((x) => x.id === id)
        if (c) return { at, along: null, centre: [c.cx, c.cy] }
        break
      }
      case 'Arc': {
        const a = (s.arcs ?? []).find((x) => x.id === id)
        if (a) return { at, along: null, centre: [a.cx, a.cy] }
        break
      }
      default:
        break
    }
  }
  return { at, along: null, centre: null }
}

/** Where a constraint's glyph or a dimension's value sits: the middle of
 *  its first curve, else its first point. */
export function anchorOf(entities: EntityRef[], s: CSketchSummary): Vec2 | null {
  for (const r of entities) {
    const id = idOf(r)
    switch (kindOf(r)) {
      case 'Line': {
        const g = segOf(s, id)
        if (g) return [(g[0][0] + g[1][0]) / 2, (g[0][1] + g[1][1]) / 2]
        break
      }
      case 'Circle': {
        const c = s.circles.find((x) => x.id === id)
        if (c) return [c.cx + c.radius * Math.SQRT1_2, c.cy + c.radius * Math.SQRT1_2]
        break
      }
      case 'Arc': {
        const a = (s.arcs ?? []).find((x) => x.id === id)
        if (a) {
          const mid = a.start_angle + norm(a.end_angle - a.start_angle) / 2
          return [a.cx + a.radius * Math.cos(mid), a.cy + a.radius * Math.sin(mid)]
        }
        break
      }
      default:
        break
    }
  }
  const p = entities.find((r) => kindOf(r) === 'Point')
  const pt = p && s.points.find((x) => x.id === idOf(p))
  return pt ? [pt.x, pt.y] : null
}

/** A constraint as a glyph on the sketch (how established sketchers mark them). */
export const CONSTRAINT_GLYPH: Partial<Record<string, string>> = {
  Horizontal: 'H',
  Vertical: 'V',
  Parallel: '∥',
  Perpendicular: '⊥',
  Equal: '=',
  Coincident: '•',
  Tangent: 'T',
  Concentric: '◎',
  PointOnCurve: '⌖',
  Midpoint: 'M',
  Symmetric: '⇋',
  Collinear: '≡',
}

/** Whether a constraint is marked on the sketch: not when every curve it
 *  touches is construction (pattern / mirror guides would bury the
 *  sketch in marks nobody placed). */
export function showsMark(entities: EntityRef[], s: CSketchSummary): boolean {
  const curves = entities.filter((r) => kindOf(r) !== 'Point')
  if (curves.length === 0) return true
  const construction = (r: EntityRef): boolean => {
    const id = idOf(r)
    switch (kindOf(r)) {
      case 'Line':
        return s.lines.find((x) => x.id === id)?.is_construction ?? false
      case 'Circle':
        return s.circles.find((x) => x.id === id)?.is_construction ?? false
      case 'Arc':
        return (s.arcs ?? []).find((x) => x.id === id)?.is_construction ?? false
      default:
        return false
    }
  }
  return !curves.every(construction)
}

/** Each spline's control polygon (dashed on the sketch): its control
 *  points are sketch points -- drag one and the curve reshapes. */
export function controlPolygons(s: CSketchSummary): Vec2[][] {
  return (s.splines ?? []).map((sp) => sp.control_points.map((p) => [p[0], p[1]] as Vec2))
}

/** What to tell the user when a drag could not be held: the kernel writes
 *  only solutions, so the sketch stays where the last frame it could hold
 *  put it. Null when it moved. */
export function dragHeldBackNote(report: Pick<SketchSolveReport, 'applied' | 'violations'>): string | null {
  if (report.applied !== false) return null
  const n = report.violations.length
  return `That drag would break ${n === 1 ? 'a constraint' : `${n} constraints`}, so the sketch stops at the last place it could hold.`
}

/** A live drag's request pump: at most one request on the wire; while it
 *  runs, newer values replace each other and only the newest goes next, so
 *  a slow answer never makes the sketch replay a stale cursor path. A
 *  frame that fails is passed over -- the next value is still sent; the
 *  drag's final request reports what the sketch could not take. Frames
 *  start at least `intervalMs` apart, so the request rate does not follow
 *  the server's speed. */
export function latestWins<T>(
  send: (value: T) => Promise<unknown>,
  intervalMs = 0,
): {
  push: (value: T) => void
  settle: () => Promise<void>
} {
  let next: { value: T } | null = null
  let running: Promise<void> | null = null
  // When the last frame went out: kept across idle spells, so a frame
  // after a pause still waits out the interval.
  let last = -Infinity
  const run = async () => {
    while (next) {
      const wait = last + intervalMs - performance.now()
      if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait))
      const { value } = next
      next = null
      last = performance.now()
      try {
        await send(value)
      } catch {
        // Passed over: the drag's final request carries the refusal.
      }
    }
    running = null
  }
  return {
    push: (value) => {
      next = { value }
      if (!running) running = run()
    },
    settle: async () => {
      while (running) await running
    },
  }
}

/**
 * How a sketch is looked at: straight at its plane (Varun 2026-12-14: "why
 * do I see the 3rd dimension when I am looking at a 2d plane?"). A standard
 * plane by its view preset; a face's frame along its normal (u x v, toward
 * the viewer) with its v axis up.
 */
export function sketchViewOf(
  plane: CSketchPlane,
): { preset: string } | { direction: [number, number, number]; up: [number, number, number] } {
  if (plane === 'xy') return { preset: 'top' }
  if (plane === 'xz') return { preset: 'front' }
  if (plane === 'yz') return { preset: 'right' }
  const [u, w] = [plane.u_axis, plane.v_axis]
  // `+ 0` turns a -0 into 0, so a direction compares (and prints) cleanly.
  const direction: [number, number, number] = [
    u[1] * w[2] - u[2] * w[1] + 0,
    u[2] * w[0] - u[0] * w[2] + 0,
    u[0] * w[1] - u[1] * w[0] + 0,
  ]
  return { direction, up: [w[0] + 0, w[1] + 0, w[2] + 0] }
}
