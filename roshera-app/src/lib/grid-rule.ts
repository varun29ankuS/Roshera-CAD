/**
 * The workview grid's rule (U6, Varun 2026-12-12: "do you see the lines in
 * the workview ? why arent they looking like in solidcraft ?").
 *
 * The grid follows the view, by the rule SolidCraft documents
 * (crates/viewport/src/grid.rs, crates/engine/src/view.rs): the minor step
 * is 1, 2 or 5 times a power of ten near a tenth of the view's half height
 * and the major step five minor, so zooming re-steps the grid instead of
 * packing it into a mesh; near a change of step the two spacings cross-fade
 * so the grid never pops; it reaches three half heights (further when the
 * plane is seen at a slant) and fades out with the distance from the middle
 * of the view, so it has no edge.
 *
 * `gridLineAlpha` is the strength the shader gives a line (`CADGrid.tsx`
 * computes the same expression in GLSL). Dependency free so it can be
 * unit-tested directly (`test/grid-rule.test.mjs`).
 */

/** Line widths on screen, in CSS pixels. */
export const GRID_WIDTH = { minor: 0.7, major: 1.0 } as const

/** How wide a cross-fade is, in powers of ten of the view's height (about
 *  19% of zoom either side of a change of step). */
const BLEND = 0.15

/** The minor and major step for a view of half height `halfHeight`. */
export function gridStep(halfHeight: number): { minor: number; major: number } {
  const raw = Math.max(Number.isFinite(halfHeight) ? halfHeight / 10 : 0, 1e-3)
  const p = 10 ** Math.floor(Math.log10(raw))
  const m = raw / p
  const minor = m < 2 ? p : m < 5 ? 2 * p : 5 * p
  return { minor, major: 5 * minor }
}

/** The grid's half size on its plane: three half heights, rounded up to a
 *  major line, stretched when the plane is seen at a slant (`slant` is the
 *  cosine between the view and the plane's normal). */
export function gridExt(halfHeight: number, major: number, slant: number): number {
  const mj = Math.max(major, 1e-3)
  const ext = Math.ceil((halfHeight * 3) / mj) * mj
  return Math.ceil(ext / Math.max(Math.abs(slant), 0.25) / mj) * mj
}

/** Where the grid starts to dim and where it is gone, measured on its plane
 *  from the middle of the view: whole out to 0.6 of the view's reach, gone by
 *  2.2 -- always inside the grid's own size (`gridExt` reaches 3), so its
 *  edge never shows. */
export function gridFade(halfHeight: number, slant: number): { start: number; end: number } {
  const reach = halfHeight / Math.max(Math.abs(slant), 0.25)
  return { start: 0.6 * reach, end: 2.2 * reach }
}

/**
 * The two spacings drawn at this zoom (`lo` finer, `hi` coarser; equal away
 * from a change of step) and how strongly the lines only one of them has
 * are drawn. Nested spacings (1 and 2, 5 and 10) cross-fade together; 2
 * and 5 do not nest, so the finer fades out over the first half and the
 * coarser in over the second -- they are never seen at once. Lines both
 * spacings have are always whole, so the grid never goes blank.
 */
export interface GridBlend {
  lo: number
  hi: number
  ownLo: number
  ownHi: number
}

const smooth = (x: number): number => {
  const t = Math.min(Math.max(x, 0), 1)
  return t * t * (3 - 2 * t)
}

export function gridBlend(halfHeight: number): GridBlend {
  const { minor } = gridStep(halfHeight)
  const single: GridBlend = { lo: minor, hi: minor, ownLo: 1, ownHi: 1 }
  const raw = halfHeight / 10
  if (!Number.isFinite(raw) || raw <= 1e-3) return single
  const p = 10 ** Math.floor(Math.log10(minor) + 1e-9)
  const mantissa = Math.round(minor / p)
  // The neighbouring steps of the 1, 2, 5 sequence.
  const [finer, coarser] = mantissa < 1.5 ? [minor * 0.5, minor * 2] : mantissa < 3.5 ? [minor * 0.5, minor * 2.5] : [minor * 0.4, minor * 2]
  const half = BLEND / 2
  const l = Math.log10(raw)
  let lo: number
  let hi: number
  if (Math.log10(coarser) - l < half) {
    lo = minor
    hi = coarser
  } else if (l - Math.log10(minor) < half && finer >= 1e-3 * (1 - 1e-9)) {
    lo = finer
    hi = minor
  } else {
    return single
  }
  const s = Math.min(Math.max((l - Math.log10(hi)) / BLEND + 0.5, 0), 1)
  const nested = Math.abs(hi / lo - Math.round(hi / lo)) < 1e-6
  if (nested) {
    const share = smooth(s)
    return { lo, hi, ownLo: 1 - share, ownHi: share }
  }
  return { lo, hi, ownLo: smooth(1 - 2 * s), ownHi: smooth(2 * s - 1) }
}

/** How strongly a place is drawn that lies on a `lo` line (`onLo`, 0..1)
 *  and/or a `hi` line (`onHi`): a line both spacings have is whole. */
export function gridLineAlpha(onLo: number, onHi: number, b: GridBlend): number {
  if (b.lo === b.hi) return Math.min(Math.max(onLo, onHi), 1)
  return Math.min(Math.max(onLo * b.ownLo, onHi * b.ownHi, Math.min(onLo, onHi)), 1)
}

/** An origin plane the grid can lie on (world Z up). */
export type GridPlaneName = 'xy' | 'xz' | 'yz'

/**
 * The plane to draw the grid on for a view whose direction toward the eye
 * is `back` (world, Z up), given the plane the last frame drew: the ground
 * (XY) unless it is seen nearly edge-on, as in the Front or Right view; then
 * the upright origin plane facing the view, so the grid stays visible. Both
 * thresholds are further for leaving than for entering, so a view hovering
 * at one does not flicker, and the wall changes from XZ to YZ only close to
 * a side view, never at the 45 degree crossing (SolidCraft's grid_plane).
 */
export function gridPlane(back: readonly [number, number, number], last: GridPlaneName): GridPlaneName {
  // About 11.5 degrees above or below the ground to leave it, 15 to return.
  const EDGE_ON = 0.2
  const EDGE_LEAVE = 0.26
  // About 15 degrees from the Front/Back or Left/Right view.
  const SIDE_VIEW = 0.966
  const [x, y, z] = back
  const horizontal = Math.hypot(x, y)
  if (![x, y, z, horizontal].every(Number.isFinite)) return 'xy'
  if (last === 'xy' && Math.abs(z) <= EDGE_ON && horizontal > 0) {
    return Math.abs(y) >= Math.abs(x) ? 'xz' : 'yz'
  }
  if (last !== 'xy' && Math.abs(z) <= EDGE_LEAVE && horizontal > 0) {
    if (Math.abs(x) / horizontal >= SIDE_VIEW) return 'yz'
    if (Math.abs(y) / horizontal >= SIDE_VIEW) return 'xz'
    return last
  }
  return 'xy'
}
