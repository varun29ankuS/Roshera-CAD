/**
 * Measuring on a drawing sheet, and naming what a new dimension measures
 * (Varun 2026-12-15: "even in drawing ... there are no annotate tools, no
 * measuring tools ... nothing for user to measure in drawing").
 *
 * A view's line work is in VIEW space: the part's own millimetres, projected.
 * The kernel places it on the paper at the view's position and scale
 * (geometry-engine `drawing/svg.rs`: `translate(x, H - y) scale(s, -s)`), so
 * with y measured UP the paper -- the sheet's own frame, the one
 * `position_mm` and the status bar use -- a view point `v` sits at
 * `position + scale * v`. A measurement taken in view space is therefore in
 * the part's millimetres whatever scale the view is drawn at; on the paper it
 * would be that times the scale.
 *
 * Honest by construction (CLAUDE.md: "operations outside a verified envelope
 * return typed errors, never approximations labeled as exact"):
 *  - a pictorial view (isometric, or any custom direction) draws lengths
 *    foreshortened, so nothing is measured in one;
 *  - two views can be drawn at different scales, so a part measurement takes
 *    both picks in one view; between views is measured on the paper, in
 *    paper millimetres, and says so;
 *  - an orthographic view shows what lies square to its direction; the
 *    numbers are as seen in that view (a slanted edge's projected length is
 *    what is drawn), which the readout names.
 *
 * A new dimension names FEATURES of the part, never a number: an edge by its
 * id (the view's edge lineage), a corner by the faces that meet there, a
 * circle by its cylinder face (`axisFace`, which the caller asks the kernel
 * for). The kernel measures it (`POST /api/drawings/{id}/added-dimensions`).
 * What the sheet cannot name -- a midpoint, a line drawn without lineage --
 * is refused, never guessed.
 *
 * Dependency free (`test/sheet-measure.test.mjs`).
 */

export type Vec = readonly [number, number]

/** The slice of a kernel `ProjectedView` this file reads. */
export interface ViewLike {
  id: string
  name: string
  projection: { kind: string }
  position_mm: readonly [number, number]
  scale: number
  polylines: readonly { points: readonly (readonly [number, number])[] }[]
  polyline_sources?: readonly { edge_id?: number | null; face_ids?: readonly number[] }[]
  circles?: readonly { cx: number; cy: number; r: number; face_ids?: readonly number[] }[]
  hidden_polylines?: readonly { points: readonly (readonly [number, number])[] }[]
  hidden_circles?: readonly { cx: number; cy: number; r: number; face_ids?: readonly number[] }[]
  ellipses?: readonly { cx: number; cy: number }[]
  show_hidden?: boolean
}

/** Where a view sits on the paper. */
export interface ViewFrame {
  position_mm: readonly [number, number]
  scale: number
}

/** A view point on the paper (sheet mm, y up). */
export function viewToSheet(p: Vec, f: ViewFrame): [number, number] {
  return [f.position_mm[0] + f.scale * p[0], f.position_mm[1] + f.scale * p[1]]
}

/** A paper point (sheet mm, y up) in a view's space. */
export function sheetToView(p: Vec, f: ViewFrame): [number, number] {
  return [(p[0] - f.position_mm[0]) / f.scale, (p[1] - f.position_mm[1]) / f.scale]
}

export interface Segment {
  a: Vec
  b: Vec
  /** The B-Rep edge that drew it, when the kernel kept the link. */
  edge: number | null
  /** The faces either side of that edge. */
  faces: readonly number[]
  hidden: boolean
}

export interface Circle {
  c: Vec
  r: number
  faces: readonly number[]
  hidden: boolean
  /** An arc of its own (a fillet's edge drawn as a polyline): its two ends
   *  and a point between them, so only its span picks. Absent: whole. */
  arc?: { a: Vec; m: Vec; b: Vec }
}

/** A view's pickable geometry, in its own space. */
export interface ViewGeometry extends ViewFrame {
  id: string
  name: string
  /** Isometric or custom: lengths drawn foreshortened. */
  pictorial: boolean
  segments: Segment[]
  circles: Circle[]
  /** Centres of circles seen obliquely (ellipses): a centre, never a radius. */
  centres: Vec[]
}

/** The run these points make along one line, from one far end to the
 *  other -- or null when they do not lie on one line. A circle seen
 *  edge-on is drawn there and back (its first point is its last), so the
 *  ends are the points farthest apart, not the first and the last. */
function straightRun(pts: readonly Vec[]): [Vec, Vec] | null {
  const far = (from: Vec) => pts.reduce((best, p) => (Math.hypot(p[0] - from[0], p[1] - from[1]) > Math.hypot(best[0] - from[0], best[1] - from[1]) ? p : best), from)
  const b = far(pts[0])
  const a = far(b)
  const ab: Vec = [b[0] - a[0], b[1] - a[1]]
  const l = Math.hypot(ab[0], ab[1])
  if (l === 0) return null
  const onLine = pts.every((p) => Math.abs(ab[0] * (p[1] - a[1]) - ab[1] * (p[0] - a[0])) / l <= 1e-6 * Math.max(1, l))
  return onLine ? [a, b] : null
}

/** The circle three points lie on, if they are not in a line. */
function circleThrough(p: Vec, q: Vec, r: Vec): { c: Vec; r: number } | null {
  const d = 2 * (p[0] * (q[1] - r[1]) + q[0] * (r[1] - p[1]) + r[0] * (p[1] - q[1]))
  if (Math.abs(d) < 1e-12) return null
  const s = (v: Vec) => v[0] * v[0] + v[1] * v[1]
  const cx = (s(p) * (q[1] - r[1]) + s(q) * (r[1] - p[1]) + s(r) * (p[1] - q[1])) / d
  const cy = (s(p) * (r[0] - q[0]) + s(q) * (p[0] - r[0]) + s(r) * (q[0] - p[0])) / d
  return { c: [cx, cy], r: Math.hypot(p[0] - cx, p[1] - cy) }
}

/**
 * A curve the kernel drew as a polyline, read back as the circle or arc it
 * is: five points or more, every point on one circle and every facet's
 * middle near it (a polygon's corners lie on a circle too; its sides do not).
 */
function arcOf(pts: readonly Vec[]): { c: Vec; r: number; closed: boolean } | null {
  const n = pts.length
  if (n < 5) return null
  const closed = Math.hypot(pts[0][0] - pts[n - 1][0], pts[0][1] - pts[n - 1][1]) <= 1e-9
  const fit = closed ? circleThrough(pts[0], pts[Math.floor(n / 3)], pts[Math.floor((2 * n) / 3)]) : circleThrough(pts[0], pts[Math.floor(n / 2)], pts[n - 1])
  if (!fit || !(fit.r > 0)) return null
  const off = (p: Vec) => Math.abs(Math.hypot(p[0] - fit.c[0], p[1] - fit.c[1]) - fit.r)
  if (!pts.every((p) => off(p) <= Math.max(1e-6, 1e-4 * fit.r))) return null
  for (let k = 1; k < n; k++) {
    if (off([(pts[k - 1][0] + pts[k][0]) / 2, (pts[k - 1][1] + pts[k][1]) / 2]) > 0.02 * fit.r) return null
  }
  return { ...fit, closed }
}

const sameCircle = (a: { c: Vec; r: number }, b: { c: Vec; r: number }) =>
  Math.hypot(a.c[0] - b.c[0], a.c[1] - b.c[1]) <= 1e-4 * Math.max(1, a.r) && Math.abs(a.r - b.r) <= 1e-4 * Math.max(1, a.r)

/** A view polyline as what it draws: one straight edge, an arc or circle,
 *  or a chain of straight edges (its corners real ends). */
function readPolyline(pts: readonly Vec[], edge: number | null, faces: readonly number[], hidden: boolean, circles: Circle[], segments: Segment[]): void {
  if (pts.length < 2) return
  const run = straightRun(pts)
  if (run) {
    // Kept in drawing order when the run is drawn one way, end to end.
    const [a, b] = Math.hypot(run[0][0] - pts[0][0], run[0][1] - pts[0][1]) <= Math.hypot(run[1][0] - pts[0][0], run[1][1] - pts[0][1]) ? run : [run[1], run[0]]
    segments.push({ a, b, edge, faces, hidden })
    return
  }
  const arc = arcOf(pts)
  if (arc) {
    // A rim the kernel also drew as a true circle: that circle stands for it.
    if (circles.some((c) => sameCircle(c, arc))) return
    circles.push({ c: arc.c, r: arc.r, faces, hidden, arc: arc.closed ? undefined : { a: pts[0], m: pts[Math.floor(pts.length / 2)], b: pts[pts.length - 1] } })
    return
  }
  for (let k = 1; k < pts.length; k++) segments.push({ a: pts[k - 1], b: pts[k], edge, faces, hidden })
}

export function viewGeometry(view: ViewLike): ViewGeometry {
  const segments: Segment[] = []
  const sources = view.polyline_sources ?? []
  const lineage = sources.length === view.polylines.length
  const shown = view.show_hidden !== false
  // The true circles first, so arcs retracing them are known as such.
  const circles: Circle[] = (view.circles ?? []).map((c) => ({ c: [c.cx, c.cy], r: c.r, faces: c.face_ids ?? [], hidden: false }))
  if (shown) for (const c of view.hidden_circles ?? []) circles.push({ c: [c.cx, c.cy], r: c.r, faces: c.face_ids ?? [], hidden: true })
  view.polylines.forEach((pl, i) => {
    const src = lineage ? sources[i] : undefined
    readPolyline(pl.points, src?.edge_id ?? null, src?.face_ids ?? [], false, circles, segments)
  })
  if (shown) for (const pl of view.hidden_polylines ?? []) readPolyline(pl.points, null, [], true, circles, segments)
  return {
    id: view.id,
    name: view.name,
    position_mm: view.position_mm,
    scale: view.scale,
    pictorial: view.projection.kind === 'isometric' || view.projection.kind === 'custom',
    segments,
    circles,
    centres: (view.ellipses ?? []).map((e) => [e.cx, e.cy] as Vec),
  }
}

// ── Picking ───────────────────────────────────────────────────────────────

export type Snap = 'end' | 'centre' | 'mid'

/** What a click took, in its view's space. A circle's `axisFace` is its
 *  cylinder face, filled in by the caller from the kernel (undefined: not
 *  asked yet; null: the kernel found none). */
export type SheetPick =
  | {
      kind: 'point'
      view: string
      at: Vec
      snap: Snap
      /** The faces meeting at a corner (an end shared by two or more edges). */
      vertexFaces: readonly number[]
      /** A circle's centre: the circle's faces, and its cylinder once asked. */
      circleFaces?: readonly number[]
      axisFace?: number | null
    }
  | { kind: 'line'; view: string; a: Vec; b: Vec; edge: number | null; faces: readonly number[] }
  | { kind: 'circle'; view: string; c: Vec; r: number; faces: readonly number[]; axisFace?: number | null }

const sub = (a: Vec, b: Vec): [number, number] => [a[0] - b[0], a[1] - b[1]]
const dot = (a: Vec, b: Vec) => a[0] * b[0] + a[1] * b[1]
const cross = (a: Vec, b: Vec) => a[0] * b[1] - a[1] * b[0]
const len = (a: Vec) => Math.hypot(a[0], a[1])
const dist = (a: Vec, b: Vec) => len(sub(a, b))
const same = (a: Vec, b: Vec) => dist(a, b) <= 1e-6

/** The nearest point of segment ab to p. */
function footOnSegment(p: Vec, a: Vec, b: Vec): [number, number] {
  const ab = sub(b, a)
  const l2 = dot(ab, ab)
  const t = l2 > 0 ? Math.max(0, Math.min(1, dot(sub(p, a), ab) / l2)) : 0
  return [a[0] + t * ab[0], a[1] + t * ab[1]]
}

/** The nearest point of the infinite line through ab to p. */
function footOnLine(p: Vec, a: Vec, b: Vec): [number, number] {
  const ab = sub(b, a)
  const l2 = dot(ab, ab)
  const t = l2 > 0 ? dot(sub(p, a), ab) / l2 : 0
  return [a[0] + t * ab[0], a[1] + t * ab[1]]
}

function nearest<T>(items: readonly T[], d: (t: T) => number, tol: number): T | null {
  let best: T | null = null
  let bestD = tol
  for (const it of items) {
    const di = d(it)
    if (di <= bestD) {
      best = it
      bestD = di
    }
  }
  return best
}

/** The faces of the edges that end at `p`: a corner's vertex, named by the
 *  faces that meet there, when two or more edges with lineage end there. */
function cornerFaces(g: ViewGeometry, p: Vec): number[] {
  const ending = g.segments.filter((s) => !s.hidden && s.faces.length > 0 && (same(s.a, p) || same(s.b, p)))
  if (ending.length < 2) return []
  return [...new Set(ending.flatMap((s) => s.faces))]
}

/**
 * What a click at view point `p` takes, `tol` view millimetres around it
 * (the caller turns its screen pixels into that): an end of an edge first,
 * then a circle's centre, then an edge's midpoint, then the nearest edge or
 * circle. Nothing near: null.
 */
/** Is the circle point nearest `p` on the circle's span (all of a whole circle)? */
function onSpan(c: Circle, p: Vec): boolean {
  if (!c.arc) return true
  const { a, m, b } = c.arc
  const d = len(sub(p, c.c))
  if (d === 0) return false
  const q: Vec = [c.c[0] + ((p[0] - c.c[0]) * c.r) / d, c.c[1] + ((p[1] - c.c[1]) * c.r) / d]
  const ab = sub(b, a)
  return Math.sign(cross(ab, sub(q, a))) === Math.sign(cross(ab, sub(m, a)))
}

export function pickAt(g: ViewGeometry, p: Vec, tol: number): SheetPick | null {
  // What is drawn visible first: a hidden line often lies exactly under a
  // visible edge (a cap's back half), and the visible one carries lineage.
  const visible: ViewGeometry = { ...g, segments: g.segments.filter((s) => !s.hidden), circles: g.circles.filter((c) => !c.hidden) }
  return pickIn(visible, g, p, tol) ?? pickIn(g, g, p, tol)
}

/** `pickAt` over the geometry `g` (corners are named from `all`). */
function pickIn(g: ViewGeometry, all: ViewGeometry, p: Vec, tol: number): SheetPick | null {
  const ends = [...g.segments.flatMap((s) => [s.a, s.b]), ...g.circles.flatMap((c) => (c.arc ? [c.arc.a, c.arc.b] : []))]
  const end = nearest(ends, (q) => dist(p, q), tol)
  if (end) return { kind: 'point', view: g.id, at: end, snap: 'end', vertexFaces: cornerFaces(all, end) }
  const circleCentre = nearest(g.circles, (c) => dist(p, c.c), tol)
  if (circleCentre) return { kind: 'point', view: g.id, at: circleCentre.c, snap: 'centre', vertexFaces: [], circleFaces: circleCentre.faces }
  const oblique = nearest(g.centres, (q) => dist(p, q), tol)
  if (oblique) return { kind: 'point', view: g.id, at: oblique, snap: 'centre', vertexFaces: [] }
  const mids = g.segments.map((s): Vec => [(s.a[0] + s.b[0]) / 2, (s.a[1] + s.b[1]) / 2])
  const mid = nearest(mids, (q) => dist(p, q), tol)
  if (mid) return { kind: 'point', view: g.id, at: mid, snap: 'mid', vertexFaces: [] }
  const seg = nearest(g.segments, (s) => dist(p, footOnSegment(p, s.a, s.b)), tol)
  const rim = nearest(g.circles.filter((c) => onSpan(c, p)), (c) => Math.abs(dist(p, c.c) - c.r), tol)
  if (seg && (!rim || dist(p, footOnSegment(p, seg.a, seg.b)) <= Math.abs(dist(p, rim.c) - rim.r))) {
    return { kind: 'line', view: g.id, a: seg.a, b: seg.b, edge: seg.edge, faces: seg.faces }
  }
  if (rim) return { kind: 'circle', view: g.id, c: rim.c, r: rim.r, faces: rim.faces }
  return null
}

// ── Measuring ─────────────────────────────────────────────────────────────

export type MeasureMode = 'any' | 'distance' | 'angle' | 'radius' | 'paper'

/** A measurement. Coordinates are in the view's space (`space: 'view'`), or
 *  on the paper (`'paper'`, sheet mm, y up) for a measurement between views. */
export type Measurement =
  | { kind: 'distance'; value: number; dx: number; dy: number; from: Vec; to: Vec; paper: boolean; view: string | null }
  | { kind: 'angle'; degrees: number; supplement: number; vertex: Vec | null; a: readonly [Vec, Vec]; b: readonly [Vec, Vec]; view: string }
  | { kind: 'circle'; diameter: number; radius: number; c: Vec; r: number; view: string }
  | { kind: 'refused'; reason: string }

export const REFUSE = {
  pictorial: (name: string) =>
    `${name} is a pictorial view: it draws lengths foreshortened, so nothing measured in it is the part's size. Measure in an orthographic view.`,
  twoViews:
    'Pick both in the same view: views can be drawn at different scales. To measure between views, use Measure on the paper (paper millimetres).',
  same: 'That is the same thing twice: pick two different things.',
  angle: 'Angle: pick two lines.',
  radius: 'Radius and diameter: pick a circle.',
  meet: 'These lines meet at an angle, so there is no one distance between them. Angle measures it.',
  parallel: 'These lines are parallel: they make no angle. Distance measures the gap.',
} as const

/** A pick's reference point (a circle's centre). */
function pointOf(p: SheetPick): Vec | null {
  return p.kind === 'point' ? p.at : p.kind === 'circle' ? p.c : null
}

function samePick(a: SheetPick, b: SheetPick): boolean {
  if (a.kind !== b.kind || a.view !== b.view) return false
  if (a.kind === 'line' && b.kind === 'line') return (same(a.a, b.a) && same(a.b, b.b)) || (same(a.a, b.b) && same(a.b, b.a))
  const pa = pointOf(a)
  const pb = pointOf(b)
  return pa !== null && pb !== null && same(pa, pb) && (a.kind !== 'circle' || b.kind !== 'circle' || Math.abs(a.r - b.r) <= 1e-6)
}

/** A pick carried onto the paper (sheet mm), for a measurement between views. */
function onPaper(p: SheetPick, f: ViewFrame): SheetPick {
  switch (p.kind) {
    case 'point':
      return { ...p, at: viewToSheet(p.at, f) }
    case 'line':
      return { ...p, a: viewToSheet(p.a, f), b: viewToSheet(p.b, f) }
    case 'circle':
      return { ...p, c: viewToSheet(p.c, f), r: p.r * f.scale }
  }
}

const parallel = (u: Vec, v: Vec) => Math.abs(cross(u, v)) <= 1e-9 * len(u) * len(v)

/** The angle two lines make, the acute one first. */
function angleOf(a: readonly [Vec, Vec], b: readonly [Vec, Vec]): { degrees: number; supplement: number; vertex: Vec | null } {
  const u = sub(a[1], a[0])
  const v = sub(b[1], b[0])
  const raw = (Math.acos(Math.max(-1, Math.min(1, Math.abs(dot(u, v)) / (len(u) * len(v))))) * 180) / Math.PI
  const den = cross(u, v)
  const vertex: Vec | null = Math.abs(den) > 1e-12 ? (() => {
    const t = cross(sub(b[0], a[0]), v) / den
    return [a[0][0] + t * u[0], a[0][1] + t * u[1]] as Vec
  })() : null
  return { degrees: raw, supplement: 180 - raw, vertex }
}

/** The distance between two picks, with the points it runs between. */
function between(a: SheetPick, b: SheetPick, mode: MeasureMode): { from: Vec; to: Vec } | 'meet' {
  const pa = pointOf(a)
  const pb = pointOf(b)
  if (pa && pb) return { from: pa, to: pb }
  if (pa && b.kind === 'line') return { from: pa, to: footOnLine(pa, b.a, b.b) }
  if (pb && a.kind === 'line') return { from: footOnLine(pb, a.a, a.b), to: pb }
  if (a.kind === 'line' && b.kind === 'line') {
    if (!parallel(sub(a.b, a.a), sub(b.b, b.a))) return 'meet'
    const m: Vec = [(a.a[0] + a.b[0]) / 2, (a.a[1] + a.b[1]) / 2]
    return { from: m, to: footOnLine(m, b.a, b.b) }
  }
  void mode
  return 'meet'
}

/**
 * Measure what was picked: `b` null is the first pick alone (a circle reads
 * its size at once; anything else waits for a second pick: null). `views`
 * holds the sheet's views by id; `mode` is the tool the person chose.
 */
export function measure(a: SheetPick, b: SheetPick | null, views: ReadonlyMap<string, ViewGeometry>, mode: MeasureMode = 'any'): Measurement | null {
  const va = views.get(a.view)
  if (!va) return null
  if (mode === 'paper') {
    if (!b) return null
    const vb = views.get(b.view)
    if (!vb) return null
    if (samePick(a, b)) return { kind: 'refused', reason: REFUSE.same }
    const r = between(onPaper(a, va), onPaper(b, vb), mode)
    if (r === 'meet') return { kind: 'refused', reason: REFUSE.meet }
    return { kind: 'distance', value: dist(r.from, r.to), dx: Math.abs(r.to[0] - r.from[0]), dy: Math.abs(r.to[1] - r.from[1]), from: r.from, to: r.to, paper: true, view: null }
  }
  if (va.pictorial) return { kind: 'refused', reason: REFUSE.pictorial(va.name) }
  if (!b) {
    if (mode === 'radius' && a.kind !== 'circle') return { kind: 'refused', reason: REFUSE.radius }
    if (mode === 'angle' && a.kind !== 'line') return { kind: 'refused', reason: REFUSE.angle }
    if (a.kind === 'circle' && (mode === 'any' || mode === 'radius')) return { kind: 'circle', diameter: 2 * a.r, radius: a.r, c: a.c, r: a.r, view: a.view }
    return null
  }
  if (mode === 'radius') return measure(a, null, views, mode)
  if (b.view !== a.view) return { kind: 'refused', reason: REFUSE.twoViews }
  if (samePick(a, b)) return { kind: 'refused', reason: REFUSE.same }
  if (mode === 'angle') {
    if (a.kind !== 'line' || b.kind !== 'line') return { kind: 'refused', reason: REFUSE.angle }
    if (parallel(sub(a.b, a.a), sub(b.b, b.a))) return { kind: 'refused', reason: REFUSE.parallel }
  }
  if (a.kind === 'line' && b.kind === 'line' && !parallel(sub(a.b, a.a), sub(b.b, b.a))) {
    if (mode === 'distance') return { kind: 'refused', reason: REFUSE.meet }
    return { kind: 'angle', ...angleOf([a.a, a.b], [b.a, b.b]), a: [a.a, a.b], b: [b.a, b.b], view: a.view }
  }
  const r = between(a, b, mode)
  if (r === 'meet') return { kind: 'refused', reason: REFUSE.meet }
  return { kind: 'distance', value: dist(r.from, r.to), dx: Math.abs(r.to[0] - r.from[0]), dy: Math.abs(r.to[1] - r.from[1]), from: r.from, to: r.to, paper: false, view: a.view }
}

const mm = (n: number) => n.toFixed(2)

/** The readout: the number that matters, and what goes with it. */
export function formatMeasurement(m: Measurement): { main: string; detail: string } {
  switch (m.kind) {
    case 'distance':
      return m.paper
        ? { main: `${mm(m.value)} mm of paper`, detail: `Δx ${mm(m.dx)}  Δy ${mm(m.dy)} mm, on the sheet (not the part)` }
        : { main: `${mm(m.value)} mm`, detail: `Δx ${mm(m.dx)}  Δy ${mm(m.dy)} mm` }
    case 'angle':
      return { main: `${mm(m.degrees)}°`, detail: `or ${mm(m.supplement)}° the other way` }
    case 'circle':
      return { main: `Ø ${mm(m.diameter)} mm`, detail: `R ${mm(m.radius)} mm` }
    case 'refused':
      return { main: m.reason, detail: '' }
  }
}

// ── Add dimension: the features a new dimension names ────────────────────

/** A feature as `POST /api/drawings/{id}/added-dimensions` names it
 *  (geometry-engine `drawing::added_dimension::FeaturePick`). */
export type FeatureRef = { type: 'edge'; edge: number } | { type: 'vertex'; faces: number[] } | { type: 'axis'; face: number }

/** The dimension the route is asked to add (`DimensionRequest`). */
export type DimensionRequestBody =
  | { kind: 'linear'; from: FeatureRef; to: FeatureRef; along: 'horizontal' | 'vertical' | 'aligned' }
  | { kind: 'angle'; from: FeatureRef; to: FeatureRef }
  | { kind: 'diameter'; face: number }
  | { kind: 'radius'; face: number }
  | { kind: 'callout'; callout: 'hole'; face: number }

/** One dimension the person can add from what they picked: what it says
 *  (the drawing's own number, before the kernel measures the part) and the
 *  request. */
export interface DimensionChoice {
  label: string
  preview: number
  request: DimensionRequestBody
}

export const NAMING = {
  mid: 'A midpoint is drawn, not a feature of the part: pick the line, one of its ends, or a circle.',
  lineage: 'This line has no link back to the part (the view was drawn without edge lineage): pick another edge, a corner or a circle.',
  corner: 'Only one edge ends here on the sheet, so the corner is not one vertex of the part: pick the edge itself, or another corner.',
  cylinder: "The kernel could not tell which of this circle's faces is its cylinder: pick its edge or a corner instead.",
  obliqueCentre: 'This centre is of a circle seen at an angle: pick it in a view that looks along its axis.',
} as const

function feature(p: SheetPick): FeatureRef | string {
  switch (p.kind) {
    case 'line':
      return p.edge === null ? NAMING.lineage : { type: 'edge', edge: p.edge }
    case 'circle':
      return typeof p.axisFace === 'number' ? { type: 'axis', face: p.axisFace } : NAMING.cylinder
    case 'point':
      if (p.snap === 'mid') return NAMING.mid
      if (p.snap === 'centre') {
        if (!p.circleFaces) return NAMING.obliqueCentre
        return typeof p.axisFace === 'number' ? { type: 'axis', face: p.axisFace } : NAMING.cylinder
      }
      return p.vertexFaces.length >= 2 ? { type: 'vertex', faces: [...p.vertexFaces] } : NAMING.corner
  }
}

const TINY = 1e-6

/** The view's axis a linear dimension square to line `u` runs along. */
function acrossLine(u: Vec): 'horizontal' | 'vertical' | 'aligned' {
  if (Math.abs(u[0]) <= TINY * len(u)) return 'horizontal'
  if (Math.abs(u[1]) <= TINY * len(u)) return 'vertical'
  return 'aligned'
}

const ALONG_WORD = { horizontal: 'Horizontal', vertical: 'Vertical', aligned: 'Aligned' } as const

/**
 * The dimensions the person can add from one or two picks, or why none: a
 * circle alone gives its diameter, radius and hole callout; two picks a
 * linear dimension (or an angle, for two edges that meet). `[]` with one
 * pick that is not a circle: pick a second. Every request names features;
 * the preview is the drawing's own number, which the kernel then measures on
 * the part.
 */
export function dimensionChoices(
  a: SheetPick,
  b: SheetPick | null,
  views: ReadonlyMap<string, ViewGeometry>,
): DimensionChoice[] | { refused: string } {
  const va = views.get(a.view)
  if (!va) return []
  if (va.pictorial) return { refused: REFUSE.pictorial(va.name) }
  if (!b) {
    const round = a.kind === 'circle' ? a : null
    if (!round) return []
    const f = feature(round)
    if (typeof f === 'string') return { refused: f }
    if (f.type !== 'axis') return []
    return [
      { label: `Ø ${mm(2 * round.r)}`, preview: 2 * round.r, request: { kind: 'diameter', face: f.face } },
      { label: `R ${mm(round.r)}`, preview: round.r, request: { kind: 'radius', face: f.face } },
      { label: 'Hole callout', preview: 2 * round.r, request: { kind: 'callout', callout: 'hole', face: f.face } },
    ]
  }
  if (b.view !== a.view) return { refused: REFUSE.twoViews }
  if (samePick(a, b)) return { refused: REFUSE.same }
  const fa = feature(a)
  if (typeof fa === 'string') return { refused: fa }
  const fb = feature(b)
  if (typeof fb === 'string') return { refused: fb }

  if (a.kind === 'line' && b.kind === 'line') {
    const u = sub(a.b, a.a)
    if (!parallel(u, sub(b.b, b.a))) {
      const { degrees } = angleOf([a.a, a.b], [b.a, b.b])
      return [{ label: `Angle ${mm(degrees)}°`, preview: degrees, request: { kind: 'angle', from: fa, to: fb } }]
    }
    const along = acrossLine(u)
    const m: Vec = [(a.a[0] + a.b[0]) / 2, (a.a[1] + a.b[1]) / 2]
    const gap = dist(m, footOnLine(m, b.a, b.b))
    return [{ label: `${ALONG_WORD[along]} ${mm(gap)}`, preview: gap, request: { kind: 'linear', from: fa, to: fb, along } }]
  }
  const line = a.kind === 'line' ? a : b.kind === 'line' ? b : null
  if (line) {
    const other = pointOf(line === a ? b : a)
    if (!other) return []
    const along = acrossLine(sub(line.b, line.a))
    const gap = dist(other, footOnLine(other, line.a, line.b))
    return [{ label: `${ALONG_WORD[along]} ${mm(gap)}`, preview: gap, request: { kind: 'linear', from: fa, to: fb, along } }]
  }
  const pa = pointOf(a)
  const pb = pointOf(b)
  if (!pa || !pb) return []
  const dx = Math.abs(pb[0] - pa[0])
  const dy = Math.abs(pb[1] - pa[1])
  const out: DimensionChoice[] = []
  if (dx > TINY) out.push({ label: `Horizontal ${mm(dx)}`, preview: dx, request: { kind: 'linear', from: fa, to: fb, along: 'horizontal' } })
  if (dy > TINY) out.push({ label: `Vertical ${mm(dy)}`, preview: dy, request: { kind: 'linear', from: fa, to: fb, along: 'vertical' } })
  if (dx > TINY && dy > TINY) {
    const d = Math.hypot(dx, dy)
    out.push({ label: `Aligned ${mm(d)}`, preview: d, request: { kind: 'linear', from: fa, to: fb, along: 'aligned' } })
  }
  return out
}

/** How far a pick's anchor is from view point `p` (view mm). */
function reach(pick: SheetPick, p: Vec): number {
  switch (pick.kind) {
    case 'point':
      return dist(p, pick.at)
    case 'line':
      return dist(p, footOnSegment(p, pick.a, pick.b))
    case 'circle':
      return Math.abs(dist(p, pick.c) - pick.r)
  }
}

/**
 * What a click at paper point `p` (sheet mm, y up) takes, `tol` paper
 * millimetres around it: the pick in whichever view has something that
 * near, the nearest on the paper when two views do.
 */
export function pickOnSheet(views: readonly ViewGeometry[], p: Vec, tol: number): SheetPick | null {
  let best: { pick: SheetPick; d: number } | null = null
  for (const g of views) {
    const pv = sheetToView(p, g)
    const pick = pickAt(g, pv, tol / g.scale)
    if (!pick) continue
    const d = reach(pick, pv) * g.scale
    if (!best || d < best.d) best = { pick, d }
  }
  return best?.pick ?? null
}

// ── The tools' flow ───────────────────────────────────────────────────────

/** Add dimension's kinds: every dimension the picks allow, or only one. */
export type DimensionMode = 'smart' | 'round' | 'angle' | 'hole'

/** A sheet tool: what the sheet's clicks go to while it is in force. */
export type SheetTool = { kind: 'measure'; mode: MeasureMode } | { kind: 'dimension'; mode: DimensionMode }

/** How many picks make the tool's answer: a circle's size takes one; the
 *  rest two (a circle picked first still shows its size at once). */
export function picksNeeded(tool: SheetTool): 1 | 2 {
  if (tool.kind === 'measure') return tool.mode === 'radius' ? 1 : 2
  return tool.mode === 'round' || tool.mode === 'hole' ? 1 : 2
}

/** The picks after one more click: a full set starts again. */
export function nextPicks(picks: readonly SheetPick[], pick: SheetPick, need: 1 | 2): SheetPick[] {
  if (need === 1 || picks.length >= 2) return [pick]
  return [...picks, pick]
}

const KIND_OF: Record<Exclude<DimensionMode, 'smart'>, { kinds: readonly DimensionRequestBody['kind'][]; want: string }> = {
  round: { kinds: ['diameter', 'radius'], want: 'Diameter or radius: pick a circle.' },
  angle: { kinds: ['angle'], want: 'Angle: pick two edges that meet.' },
  hole: { kinds: ['callout'], want: "Hole callout: pick a hole's circle." },
}

/** The choices a dimension tool of `mode` offers, or what to pick instead. */
export function choicesFor(mode: DimensionMode, choices: DimensionChoice[] | { refused: string }): DimensionChoice[] | { refused: string } {
  if (mode === 'smart' || !Array.isArray(choices)) return choices
  const { kinds, want } = KIND_OF[mode]
  const kept = choices.filter((c) => kinds.includes(c.request.kind))
  return kept.length > 0 || choices.length === 0 ? kept : { refused: want }
}
