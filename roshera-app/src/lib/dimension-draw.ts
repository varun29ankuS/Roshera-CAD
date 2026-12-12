/**
 * How a dimension is DRAWN on screen (U4, Varun 2026-12-11: "the
 * dimensioning lines look amazing ... ours look really bad").
 *
 * Everything here is in screen pixels, so a dimension keeps one size at
 * every zoom, the way an engineer reads a drawing: extension lines start a
 * small gap off the geometry and run a little past the dimension line; the
 * dimension line stands off the side away from the sketch and is broken
 * around the value; arrows have one size; the value is always level on the
 * screen. A diameter or radius is a leader instead: an arrow on the rim, a
 * line out along the radius, a short level shoulder, then the value.
 *
 * The caller projects the geometry to the screen and measures the value's
 * tag; this file only decides where the strokes go. Dependency free so it
 * can be unit-tested directly (`test/dimension-draw.test.mjs`).
 */

/** A point on screen, in CSS pixels, y down. */
export interface Px {
  x: number
  y: number
}

export type Segment = [Px, Px]
/** An arrowhead: its tip, then the two corners of its base. */
export type Arrow = [Px, Px, Px]

/** The look, in pixels (taken from the sketch screen Varun approved). */
export const DIM = {
  /** Space between the geometry and the start of an extension line. */
  gap: 6,
  /** How far the dimension line stands off the geometry. */
  offset: 36,
  /** How far an extension line runs past the dimension line. */
  overshoot: 6,
  arrowLen: 10,
  arrowHalf: 4.5,
  /** The value's tag height. */
  tagH: 22,
  /** Space between a broken line's end and the tag. */
  tagGap: 1,
  /** A short dimension's line beyond its outside arrows. */
  tail: 6,
  /** A diameter or radius leader: out along the radius, then level. */
  leader: 56,
  shoulder: 16,
} as const

/** Strokes of one drawn dimension; `tag` is the CENTRE of its value. */
export interface DimDrawing {
  extension: Segment[]
  line: Segment[]
  arrows: Arrow[]
  tag: Px
}

const add = (p: Px, d: Px, k: number): Px => ({ x: p.x + d.x * k, y: p.y + d.y * k })

/** An arrow whose tip is at `tip`, pointing along `dir` (a unit vector). */
function arrow(tip: Px, dir: Px): Arrow {
  const base = add(tip, dir, -DIM.arrowLen)
  const n = { x: -dir.y, y: dir.x }
  return [tip, add(base, n, DIM.arrowHalf), add(base, n, -DIM.arrowHalf)]
}

/** How far a line along the unit direction `d` runs from the centre of a
 *  level tag `w` wide before it leaves the tag -- through whichever side it
 *  meets first -- plus the gap a broken line keeps from it. */
function halfAlong(d: Px, w: number): number {
  const ax = Math.abs(d.x) > 1e-9 ? w / 2 / Math.abs(d.x) : Infinity
  const ay = Math.abs(d.y) > 1e-9 ? DIM.tagH / 2 / Math.abs(d.y) : Infinity
  return Math.min(ax, ay) + DIM.tagGap
}

/**
 * A length or distance between the screen points `a` and `b`, with a tag
 * `tagW` pixels wide. `away` is a point the dimension should stand off
 * from (the middle of the sketch); with none it stands above the line.
 * Two coincident points have no dimension to draw: `null`.
 */
export function layoutLinear(a: Px, b: Px, away: Px | null, tagW: number): DimDrawing | null {
  const len = Math.hypot(b.x - a.x, b.y - a.y)
  if (!(len > 1e-6)) return null
  const d = { x: (b.x - a.x) / len, y: (b.y - a.y) / len }
  let n = { x: -d.y, y: d.x }
  const mid = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }
  const side = away ? n.x * (mid.x - away.x) + n.y * (mid.y - away.y) : 0
  if (side < 0 || (side === 0 && (n.y > 0 || (n.y === 0 && n.x < 0)))) n = { x: -n.x, y: -n.y }

  const A = add(a, n, DIM.offset)
  const B = add(b, n, DIM.offset)
  const extension: Segment[] = [
    [add(a, n, DIM.gap), add(a, n, DIM.offset + DIM.overshoot)],
    [add(b, n, DIM.gap), add(b, n, DIM.offset + DIM.overshoot)],
  ]
  const h = halfAlong(d, tagW)
  const back = { x: -d.x, y: -d.y }

  if (len >= 2 * DIM.arrowLen + 2 * h) {
    const tag = add(A, d, len / 2)
    return {
      extension,
      line: [
        [A, add(tag, d, -h)],
        [add(tag, d, h), B],
      ],
      arrows: [arrow(A, back), arrow(B, d)],
      tag,
    }
  }
  // Too short: the arrows point in from outside and the value moves past
  // the second extension line, on the line's own run.
  const start = add(A, d, -(DIM.arrowLen + DIM.tail))
  const tag = add(B, d, DIM.arrowLen + DIM.tail + h)
  return {
    extension,
    line: [[start, add(tag, d, -h)]],
    arrows: [arrow(A, d), arrow(B, back)],
    tag,
  }
}

/**
 * A diameter or radius, read off the rim point `rim` of a circle centred
 * at `centre` (both on screen), with a tag `tagW` pixels wide.
 */
export function layoutLeader(rim: Px, centre: Px, tagW: number): DimDrawing | null {
  const len = Math.hypot(rim.x - centre.x, rim.y - centre.y)
  // A circle seen edge-on or too small to resolve: lean up and right.
  const r = len > 1e-6 ? { x: (rim.x - centre.x) / len, y: (rim.y - centre.y) / len } : { x: Math.SQRT1_2, y: -Math.SQRT1_2 }
  const elbow = add(rim, r, DIM.leader)
  const sx = r.x < 0 ? -1 : 1
  const end = { x: elbow.x + sx * DIM.shoulder, y: elbow.y }
  return {
    extension: [],
    line: [
      [rim, elbow],
      [elbow, end],
    ],
    arrows: [arrow(rim, { x: -r.x, y: -r.y })],
    tag: { x: end.x + sx * (tagW / 2 + DIM.tagGap), y: end.y },
  }
}

/** A box level on the screen. */
export interface Box {
  x0: number
  y0: number
  x1: number
  y1: number
}

/** The box of a value tag `w` wide centred at `c`. */
export function tagBox(c: Px, w: number): Box {
  return { x0: c.x - w / 2, x1: c.x + w / 2, y0: c.y - DIM.tagH / 2, y1: c.y + DIM.tagH / 2 }
}

/** A constraint mark (H, V, ∥, ...) as SolidCraft places them: just off its
 *  curve, outside the sketch -- inside when a dimension is there. */
export const GLYPH = {
  /** Centre of the mark from the curve. */
  off: 14,
  /** Half the mark's box. */
  half: 9,
  /** Between marks fanned out along one curve. */
  step: 18,
} as const

/** Whether the segment p-q meets the box (Liang-Barsky clipping). */
function segmentMeetsBox([p, q]: Segment, b: Box): boolean {
  let t0 = 0
  let t1 = 1
  const dx = q.x - p.x
  const dy = q.y - p.y
  const edges: Array<[number, number]> = [
    [-dx, p.x - b.x0],
    [dx, b.x1 - p.x],
    [-dy, p.y - b.y0],
    [dy, b.y1 - p.y],
  ]
  for (const [den, num] of edges) {
    if (den === 0) {
      if (num < 0) return false
      continue
    }
    const t = num / den
    if (den < 0) {
      if (t > t1) return false
      if (t > t0) t0 = t
    } else {
      if (t < t0) return false
      if (t < t1) t1 = t
    }
  }
  return t0 <= t1
}

const boxesMeet = (a: Box, b: Box): boolean => a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1

/**
 * Where a constraint mark goes: `anchor` is the point on its curve, `out`
 * the unit normal pointing out of the sketch, `along` the unit direction of
 * the curve there, `fan` its place among the marks on that spot. It stands
 * `GLYPH.off` outside the curve, inside when the outside spot meets one of
 * the drawn dimensions' tags or strokes (`obstacles`); when both sides are
 * taken it stays outside.
 */
export function placeGlyph(anchor: Px, out: Px, along: Px, fan: number, obstacles: { boxes: Box[]; segments: Segment[] }): Px {
  const base = add(anchor, along, fan * GLYPH.step)
  const outside = add(base, out, GLYPH.off)
  const inside = add(base, out, -GLYPH.off)
  const free = (p: Px): boolean => {
    const b = { x0: p.x - GLYPH.half, x1: p.x + GLYPH.half, y0: p.y - GLYPH.half, y1: p.y + GLYPH.half }
    return !obstacles.boxes.some((o) => boxesMeet(b, o)) && !obstacles.segments.some((s) => segmentMeetsBox(s, b))
  }
  if (free(outside) || !free(inside)) return outside
  return inside
}

/** The unit normal to the unit direction `d` at `at` that points away from
 *  `away` (the middle of the sketch); with none, up the screen. */
export function outwardNormal(d: Px, at: Px, away: Px | null): Px {
  const n = { x: -d.y, y: d.x }
  const side = away ? n.x * (at.x - away.x) + n.y * (at.y - away.y) : 0
  if (side < 0 || (side === 0 && (n.y > 0 || (n.y === 0 && n.x < 0)))) return { x: -n.x, y: -n.y }
  return n
}
