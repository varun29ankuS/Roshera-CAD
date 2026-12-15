/**
 * The icons of the tools added to make the ribbon whole (Varun 2026-12-14:
 * "put all the icons in .. we can connect the icons slowly as we evolve ...
 * this needs to be comprehensive on the ui"). Keyed by command id; each shows
 * what its tool does, drawn in the app's two languages -- never traced from
 * SolidCraft's artwork:
 *
 *  - part tools as small solids (`./model-glyphs`): true isometric, lit from
 *    the upper left; blue the part, amber what the tool adds or changes, red
 *    what it removes or finds wrong, dashed a reference; datum planes are
 *    amber sheets, axes dash-dot;
 *  - sketch tools flat and bold (`./sketch-glyphs`): blue geometry, dark
 *    points, amber what the tool adds, grey dashed construction, red what
 *    goes.
 *
 * Plain strings (the inner markup of a 24 x 24 SVG), so the app and the
 * review sheet draw the very same pictures. Gradient and clip ids start with
 * the glyph's key (dots made dashes), so many icons can share one page.
 */

import { AMBER, BLUE, DARK, P, RED, arrow, box, cylinder, disc, f, ghostBox, type Palette, type V3 } from './model-glyphs.ts'
import { DRAWING_GLYPHS } from './drawing-glyphs.ts'
import { WORKSPACE_GLYPHS } from './workspace-glyphs.ts'

// ── The solid kit ────────────────────────────────────────────────────────

const GREY = '#64748b'
const GREEN = '#1a8a4c'
const NAVY = '#0d4a85' // a hole's mouth
const DEEP = '#0f1f4d' // looking down a hole
const PLANE = 'rgba(245,158,11,0.32)' // a new datum plane
const REF = 'rgba(100,116,139,0.10)' // a reference plane
const dash = 'stroke-dasharray="1.6 1.2"'
const dashdot = 'stroke-dasharray="3.6 1.4 1 1.4"'
const GREEN_PAL: Palette = { top: '#bbf7d0', front: '#4ade80', right: '#20a35a', edge: '#14532d' }
const GREY_PAL: Palette = { top: '#e2e8f0', front: '#cbd5e1', right: '#8fa3b8', edge: '#475569' }

const id = (key: string, n: string) => `${key.replace(/\./g, '-')}-${n}`
const add = (a: V3, b: V3): V3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
const d3 = (ps: readonly V3[], closed = false) =>
  ps
    .map(P)
    .map(([x, y], i) => `${i ? 'L' : 'M'}${f(x)},${f(y)}`)
    .join(' ') + (closed ? ' Z' : '')
/** A polyline through model points. */
const line3 = (ps: readonly V3[], c: string, w = 1.4, extra = '') =>
  `<path d="${d3(ps)}" fill="none" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
/** A filled polygon through model points. */
const face = (ps: readonly V3[], fill: string, stroke: string, w = 0.8, extra = '') =>
  `<path d="${d3(ps, true)}" fill="${fill}" stroke="${stroke}" stroke-width="${w}" stroke-linejoin="round" ${extra}/>`
/** A point, drawn at a model point. */
const dot3 = (v: V3, c: string = DARK, r = 1.6, ring = '') => {
  const [x, y] = P(v)
  return `<circle cx="${f(x)}" cy="${f(y)}" r="${r}" fill="${c}" ${ring ? `stroke="${ring}" stroke-width="0.8"` : ''}/>`
}
/** A parallelogram from corner `o` along `u` and `v`. */
const quad = (o: V3, u: V3, v: V3): V3[] => [o, add(o, u), add(add(o, u), v), add(o, v)]
/** A new datum plane (amber sheet) or a reference plane (dashed grey). */
const plane = (o: V3, u: V3, v: V3, kind: 'new' | 'ref' = 'new') =>
  kind === 'new' ? face(quad(o, u, v), PLANE, AMBER.right, 1.1) : face(quad(o, u, v), REF, GREY, 0.9, dash)
/** An axis: dash-dot. */
const axis = (a: V3, b: V3, c: string = AMBER.right, w = 1.8) => line3([a, b], c, w, dashdot)
/** Points sampled along a model curve. */
const curve = (fn: (t: number) => V3, n = 24): V3[] => Array.from({ length: n + 1 }, (_, i) => fn(i / n))
/** A circle (or arc) on a horizontal plane. */
const ring = (cx: number, cy: number, z: number, r: number, a0 = 0, a1 = Math.PI * 2, n = 32): V3[] =>
  curve((t) => {
    const a = a0 + (a1 - a0) * t
    return [cx + r * Math.cos(a), cy + r * Math.sin(a), z]
  }, n)
/** A round bar along a model path: shaded across, light on its upper left. */
const tube = (ps: readonly V3[], pal: Palette = BLUE, w = 4.4) =>
  line3(ps, pal.edge, w + 1.3) + line3(ps, pal.right, w) + line3(ps, pal.front, w * 0.6) + `<g transform="translate(-0.5,-0.6)">${line3(ps, pal.top, w * 0.24)}</g>`
/** A shaded ball, centre and radius on screen. */
const ball = (gid: string, cx: number, cy: number, r: number, pal: Palette = BLUE) =>
  `<defs><radialGradient id="${gid}" cx="0.36" cy="0.32" r="0.75"><stop offset="0" stop-color="${pal.top}"/><stop offset="0.55" stop-color="${pal.front}"/><stop offset="1" stop-color="${pal.right}"/></radialGradient></defs>` +
  `<circle cx="${cx}" cy="${cy}" r="${r}" fill="url(#${gid})" stroke="${pal.edge}" stroke-width="0.8"/>`
/** A box with an open (hollow) end: a tube's end, a pocket. */
const hollowTop = (o: V3, a: number, b: number, c: number, t: number, pal: Palette = BLUE) =>
  box(o, a, b, c, pal) + face(quad([o[0] + t, o[1] + t, o[2] + c], [a - 2 * t, 0, 0], [0, b - 2 * t, 0]), NAVY, pal.edge)
const hollowRight = (o: V3, a: number, b: number, c: number, t: number, pal: Palette = BLUE) =>
  box(o, a, b, c, pal) + face(quad([o[0] + a, o[1] + t, o[2] + t], [0, b - 2 * t, 0], [0, 0, c - 2 * t]), NAVY, pal.edge)

/** A thin sheet bent to a profile in the y-z plane, run from x0 to x1: the
 *  language of sheet metal. Each segment takes its own palette; the end at
 *  x1 shows the sheet's thickness. Drawn far to near. */
function sheet(profile: readonly (readonly [number, number])[], x0: number, x1: number, pal: (i: number) => Palette = () => BLUE): string {
  const segs = profile.slice(1).map((b, i) => ({ a: profile[i], b, i }))
  segs.sort((s, t) => s.a[1] + s.b[1] - s.a[0] - s.b[0] - (t.a[1] + t.b[1] - t.a[0] - t.b[0]))
  let out = ''
  for (const { a, b, i } of segs) {
    const p = pal(i)
    const [dy, dz] = [b[0] - a[0], b[1] - a[1]]
    const shade = Math.abs(dy) > Math.abs(dz) ? p.top : p.front
    out += face([[x0, a[0], a[1]], [x1, a[0], a[1]], [x1, b[0], b[1]], [x0, b[0], b[1]]], shade, p.edge, 0.6)
  }
  for (const { a, b, i } of segs) out += line3([[x1, a[0], a[1]], [x1, b[0], b[1]]], pal(i).right, 1.9)
  return out
}
/** Points along an arc in the y-z plane (for a bend). */
const bend = (cy: number, cz: number, r: number, a0: number, a1: number, n = 6): [number, number][] =>
  Array.from({ length: n + 1 }, (_, i) => {
    const a = ((a0 + ((a1 - a0) * i) / n) * Math.PI) / 180
    return [cy + r * Math.cos(a), cz + r * Math.sin(a)]
  })

/** A sheet surface over x and y, its height z(x, y): the language of
 *  surfaces (no thickness). */
function surf(z: (x: number, y: number) => number, pal: Palette = BLUE, x0 = 0.5, x1 = 11.5, y0 = 0.5, y1 = 11.5, extra = ''): string {
  const n = 12
  const edge = (fn: (t: number) => [number, number]) => curve((t) => {
    const [x, y] = fn(t)
    return [x, y, z(x, y)]
  }, n)
  const front = edge((t) => [x0 + (x1 - x0) * t, y0])
  const right = edge((t) => [x1, y0 + (y1 - y0) * t])
  const back = edge((t) => [x1 - (x1 - x0) * t, y1])
  const left = edge((t) => [x0, y1 - (y1 - y0) * t])
  return face([...front, ...right, ...back, ...left], pal.top, pal.edge, 0.9, extra)
}
/** Points along a straight run on a surface z(x, y). */
const on = (z: (x: number, y: number) => number, x0: number, y0: number, x1: number, y1: number, n = 10): V3[] =>
  curve((t) => {
    const [x, y] = [x0 + (x1 - x0) * t, y0 + (y1 - y0) * t]
    return [x, y, z(x, y)]
  }, n)
/** A gently waved sheet rising toward the back, so it shows its face. */
const sheetZ = (z0: number, amp = 1.2) => (x: number, y: number) => z0 + 0.45 * y + amp * Math.sin(((x - 0.5) / 11) * Math.PI * 2)
const wave = (z0: number, amp: number, phase = 0) => (x: number) => z0 + amp * Math.sin(((x - 0.5) / 11) * Math.PI * 2 + phase)

/** A small pencil at the upper right: the tool edits. */
const pencil = `<path d="M13.6 12.2 L20.6 5.2 L22.8 7.4 L15.8 14.4 Z" fill="${AMBER.front}" stroke="${AMBER.edge}" stroke-width="0.8" stroke-linejoin="round"/><path d="M13.6 12.2 L12.6 15.4 L15.8 14.4 Z" fill="${DARK}"/>`
/** A plus badge at the lower right: the tool adds one. */
const plusBadge = `<circle cx="18.6" cy="18.6" r="4.4" fill="${AMBER.right}" stroke="#fff" stroke-width="0.9"/><path d="M18.6 16 V21.2 M16 18.6 H21.2" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`
/** A red cross badge: the tool removes one. */
const crossBadge = `<circle cx="18.6" cy="18.6" r="4.4" fill="${RED.right}" stroke="#fff" stroke-width="0.9"/><path d="M16.8 16.8 L20.4 20.4 M20.4 16.8 L16.8 20.4" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`
/** A tick badge: the tool checks. */
const tickBadge = `<circle cx="18.6" cy="18.6" r="4.4" fill="#20a35a" stroke="#fff" stroke-width="0.9"/><path d="M16.4 18.8 L18 20.4 L21 17" fill="none" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>`
/** A magnifier over the lower right. */
const lens = `<circle cx="16" cy="15.5" r="4.6" fill="rgba(255,255,255,0.55)" stroke="${DARK}" stroke-width="1.8"/><path d="M19.4 19 L22.6 22.2" stroke="${DARK}" stroke-width="2.4" stroke-linecap="round"/>`
/** A flat arrowhead at screen point (x, y), pointing at angle `a` (radians). */
const head = (x: number, y: number, a: number, c: string, s = 2.8) =>
  `<path d="M${f(x)},${f(y)} L${f(x - s * Math.cos(a - 0.5))},${f(y - s * Math.sin(a - 0.5))} L${f(x - s * Math.cos(a + 0.5))},${f(y - s * Math.sin(a + 0.5))} Z" fill="${c}"/>`
/** A curved arrow round a horizontal circle at height z: turning. */
function turn(cx: number, cy: number, z: number, r: number, c: string = AMBER.right, a0 = 0.4, a1 = 4.6): string {
  const ps = ring(cx, cy, z, r, a0, a1, 24)
  const [x1, y1] = P(ps[ps.length - 2])
  const [x2, y2] = P(ps[ps.length - 1])
  return line3(ps, c, 1.5) + head(x2, y2, Math.atan2(y2 - y1, x2 - x1), c)
}
/** A sketch plane (green), as New sketch draws it. */
const sketchPlane = (z = 2) => face(quad([0, 0, z], [14, 0, 0], [0, 14, 0]), 'rgba(32,163,90,0.14)', GREEN, 1)

// ── The flat kit (the sketch tab's language) ─────────────────────────────

const G = '#2f8fe0' // geometry
const FILL = 'rgba(47,143,224,0.16)'
const PT = 'currentColor'
const A = '#f29d0b'
const X = '#8fa3b8'
const R = '#e8472e'
const W = 2.6
const ln = (x1: number, y1: number, x2: number, y2: number, c = G, extra = '', w = W) =>
  `<line x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" ${extra}/>`
const dt = (x: number, y: number, c = PT, r = 2.1) => `<circle cx="${x}" cy="${y}" r="${r}" fill="${c}"/>`
const sq = (x: number, y: number, c = PT, s = 3.4) => `<rect x="${x - s / 2}" y="${y - s / 2}" width="${s}" height="${s}" fill="${c}"/>`
const pa = (d: string, c = G, extra = '', w = W) =>
  `<path d="${d}" fill="none" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
const sh = (d: string, c = G, fill = FILL, w = W) =>
  `<path d="${d}" fill="${fill}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>`
const rg = (x: number, y: number, r: number, c = G, fill = 'none', w = W, extra = '') =>
  `<circle cx="${x}" cy="${y}" r="${r}" fill="${fill}" stroke="${c}" stroke-width="${w}" ${extra}/>`
const rc = (x: number, y: number, w: number, h: number, c = G, fill = FILL, sw = W, extra = '') =>
  `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="0.6" fill="${fill}" stroke="${c}" stroke-width="${sw}" stroke-linejoin="round" ${extra}/>`
const tx = (x: number, y: number, t: string, c = A, size = 8.5) =>
  `<text x="${x}" y="${y}" font-family="ui-sans-serif,system-ui,sans-serif" font-size="${size}" font-weight="800" fill="${c}" text-anchor="middle">${t}</text>`
const dsh = 'stroke-dasharray="3 2.4"'
const cdsh = 'stroke-dasharray="4 2 1.5 2"'
/** A construction line across the square, with arrows: it has no end. */
const xline = (x1: number, y1: number, x2: number, y2: number) => {
  const a = Math.atan2(y2 - y1, x2 - x1)
  return ln(x1, y1, x2, y2, X, dsh, 2.2) + head(x2, y2, a, X, 3.2) + head(x1, y1, a + Math.PI, X, 3.2)
}
/** A document page; `inner` is drawn on it. */
const page = (inner: string) =>
  `<path d="M4.5 2 H14.5 L19.5 7 V22 H4.5 Z" fill="rgba(148,163,184,0.14)" stroke="${PT}" stroke-width="1.5" stroke-linejoin="round"/><path d="M14.5 2 V7 H19.5" fill="none" stroke="${PT}" stroke-width="1.3" stroke-linejoin="round"/>` + inner
/** A flat arrow from (x1, y1) to (x2, y2). */
const farrow = (x1: number, y1: number, x2: number, y2: number, c = A, w = 2.2) =>
  ln(x1, y1, x2 - (w * (x2 - x1)) / Math.hypot(x2 - x1, y2 - y1), y2 - (w * (y2 - y1)) / Math.hypot(x2 - x1, y2 - y1), c, '', w) + head(x2, y2, Math.atan2(y2 - y1, x2 - x1), c, 3.6)
/** A table: a grid of rows. */
const table = (x: number, y: number, w: number, h: number, rows: number, cols: number, head0 = A) => {
  let s = rc(x, y, w, h, PT, 'rgba(148,163,184,0.12)', 1.5) + `<rect x="${x}" y="${y}" width="${w}" height="${h / rows}" fill="${head0}" opacity="0.55"/>`
  for (let r = 1; r < rows; r++) s += ln(x, y + (h * r) / rows, x + w, y + (h * r) / rows, PT, '', 1)
  for (let c = 1; c < cols; c++) s += ln(x + (w * c) / cols, y, x + (w * c) / cols, y + h, PT, '', 1)
  return s
}
/** A camera (a named view). */
const camera = `<rect x="2.5" y="8" width="13" height="10" rx="2" fill="${FILL}" stroke="${G}" stroke-width="2"/><path d="M15.5 11 L21.5 8 V18 L15.5 15 Z" fill="${FILL}" stroke="${G}" stroke-width="2" stroke-linejoin="round"/><circle cx="9" cy="13" r="2.4" fill="${G}"/>`
/** A gear on a horizontal plane at height z. */
function gear(cx: number, cy: number, z: number, r: number, teeth: number, pal: Palette, h = 2.4): string {
  const n = teeth * 4
  const profile = (zz: number) =>
    Array.from({ length: n }, (_, i): V3 => {
      const a = (i / n) * Math.PI * 2
      const rr = i % 4 < 2 ? r : r * 0.8
      return [cx + rr * Math.cos(a), cy + rr * Math.sin(a), zz]
    })
  const top = profile(z + h)
  const bottom = profile(z)
  let sides = ''
  for (let i = 0; i < n; i++) {
    const j = (i + 1) % n
    const a = (i / n) * Math.PI * 2
    if (Math.cos(a) - Math.sin(a) > -0.3) sides += face([bottom[i], bottom[j], top[j], top[i]], Math.cos(a) > Math.sin(a) + 0.6 ? pal.right : pal.front, pal.edge, 0.4)
  }
  return sides + face(top, pal.top, pal.edge, 0.7) + face(ring(cx, cy, z + h, r * 0.28), NAVY, pal.edge, 0.7)
}
/** A hex bolt standing up. */
function bolt(key: string, cx: number, cy: number, pal: Palette = BLUE): string {
  const hex = (z: number) => Array.from({ length: 6 }, (_, i): V3 => [cx + 3.4 * Math.cos((i * Math.PI) / 3 + 0.26), cy + 3.4 * Math.sin((i * Math.PI) / 3 + 0.26), z])
  const lo = hex(9)
  const hi = hex(11.5)
  let head0 = ''
  for (let i = 0; i < 6; i++) {
    const j = (i + 1) % 6
    const a = (i * Math.PI) / 3 + 0.26 + Math.PI / 6
    if (Math.cos(a) - Math.sin(a) > 0) head0 += face([lo[i], lo[j], hi[j], hi[i]], Math.cos(a) > Math.sin(a) + 0.9 ? pal.right : pal.front, pal.edge, 0.5)
  }
  let threads = ''
  for (let k = 0; k < 4; k++) {
    threads += line3(
      curve((t) => {
        const a = -2.36 + 3.14 * t
        return [cx + 1.75 * Math.cos(a), cy + 1.75 * Math.sin(a), 1.5 + 1.8 * k + 0.7 * t]
      }, 10),
      pal.edge,
      0.7,
    )
  }
  return cylinder(id(key, 'shank'), cx, cy, 0.5, 1.7, 8.6, pal) + threads + head0 + face(hi, pal.top, pal.edge, 0.7)
}
/** A triangulated patch (a mesh). */
function mesh(corner: V3, u: V3, v: V3, nu: number, nv: number, c: string, fill = 'rgba(148,163,184,0.18)'): string {
  let s = face(quad(corner, u, v), fill, c, 0.8)
  const at = (i: number, j: number): V3 => add(add(corner, [(u[0] * i) / nu, (u[1] * i) / nu, (u[2] * i) / nu]), [(v[0] * j) / nv, (v[1] * j) / nv, (v[2] * j) / nv])
  for (let i = 1; i < nu; i++) s += line3([at(i, 0), at(i, nv)], c, 0.5)
  for (let j = 1; j < nv; j++) s += line3([at(0, j), at(nu, j)], c, 0.5)
  for (let i = 0; i < nu; i++) for (let j = 0; j < nv; j++) s += line3([at(i, j), at(i + 1, j + 1)], c, 0.5)
  return s
}

// ── The glyphs ───────────────────────────────────────────────────────────

const helixFront = (cx: number, cy: number, r: number, z0: number, z1: number, turns: number, front: boolean) => {
  const out: V3[][] = []
  let cur: V3[] = []
  const n = turns * 32
  for (let i = 0; i <= n; i++) {
    const a = (i / n) * turns * Math.PI * 2
    const p: V3 = [cx + r * Math.cos(a), cy + r * Math.sin(a), z0 + ((z1 - z0) * i) / n]
    const isFront = Math.cos(a) - Math.sin(a) > 0
    if (isFront === front) cur.push(p)
    else if (cur.length) {
      out.push(cur)
      cur = []
    }
  }
  if (cur.length) out.push(cur)
  return out
}

export const TOOL_GLYPHS = {
  // The Drawing workspace's tools: a sheet, the part drawn in blue, the
  // annotation in amber (`./drawing-glyphs`).
  ...DRAWING_GLYPHS,
  // The Assembly, Simulate and DFM workspaces' tools: two parts and their
  // joint; a held, loaded, coloured beam; the part with its problem in red
  // (`./workspace-glyphs`).
  ...WORKSPACE_GLYPHS,
  // ── Solid › Sketch ──────────────────────────────────────────────────────
  'model.edit-sketch': sketchPlane() + face(ring(7, 7, 2, 3.6), 'none', GREEN, 1.4) + line3([[3, 3, 2], [11, 3, 2]], GREEN, 1.4) + pencil,
  'sketch3d.new':
    ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 11.5], [3, 11.5, 11.5]], GREEN, 2.2) +
    ([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 11.5], [3, 11.5, 11.5]] as V3[]).map((v) => dot3(v, DARK, 1.4)).join(''),
  'sketch3d.line': ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3([[0.5, 0.5, 0.5], [11.5, 11.5, 11.5]], GREEN, 2.4) + dot3([0.5, 0.5, 0.5], DARK, 1.8) + dot3([11.5, 11.5, 11.5], DARK, 1.8),
  'sketch3d.arc': (() => {
    const ps = curve((t) => {
      const a = Math.PI * t
      return [6 + 5.5 * Math.cos(a), 6 - 2.5 * Math.sin(a), 3 + 7 * Math.sin(a)]
    })
    return ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3(ps, GREEN, 2.4) + dot3(ps[0], DARK, 1.8) + dot3(ps[ps.length - 1], DARK, 1.8)
  })(),
  'sketch3d.spline': (() => {
    const ps = curve((t) => [1 + 10 * t, 6 + 5 * Math.sin(Math.PI * 2 * t), 1 + 10 * t])
    return ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3(ps, GREEN, 2.4) + dot3(ps[0], DARK, 1.8) + dot3(ps[ps.length - 1], DARK, 1.8)
  })(),
  'sketch3d.control-spline': (() => {
    const cp: V3[] = [[1, 1, 1], [3, 12, 4], [10, 0, 8], [11.5, 11.5, 11.5]]
    const bez = curve((t) => {
      const u = 1 - t
      const w = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t]
      return [0, 1, 2].map((k) => w.reduce((s, wi, i) => s + wi * cp[i][k], 0)) as unknown as V3
    })
    return line3(cp, GREY, 1, dash) + line3(bez, GREEN, 2.4) + cp.map((v) => {
      const [x, y] = P(v)
      return `<rect x="${f(x - 1.5)}" y="${f(y - 1.5)}" width="3" height="3" fill="${DARK}"/>`
    }).join('')
  })(),
  'sketch3d.blend': (() => {
    const c: V3[] = [[4, 0.5, 1.5], [9, 0.5, 1.5], [3, 0.5, 10.5], [8, 0.5, 10.5]]
    const b = curve((t) => {
      const u = 1 - t
      return [0, 1, 2].map((k) => u * u * u * c[0][k] + 3 * u * u * t * c[1][k] + 3 * u * t * t * c[2][k] + t * t * t * c[3][k]) as unknown as V3
    })
    return ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3([[-1.5, 0.5, 1.5], [4, 0.5, 1.5]], GREEN, 2.6) + line3([[8, 0.5, 10.5], [13.5, 0.5, 10.5]], GREEN, 2.6) + line3(b, AMBER.right, 2.4) + dot3(c[0], DARK, 1.6) + dot3(c[3], DARK, 1.6)
  })(),
  'sketch3d.point':
    ghostBox([0.5, 0.5, 0.5], 11, 11, 11) + line3([[6, 6, 6], [11, 6, 6]], '#e8472e', 1.3) + line3([[6, 6, 6], [6, 11, 6]], '#20a35a', 1.3) + line3([[6, 6, 6], [6, 6, 11]], '#2f8fe0', 1.3) + dot3([6, 6, 6], AMBER.right, 2.6, '#fff'),

  // ── Solid › Create ──────────────────────────────────────────────────────
  'model.revolve':
    cylinder(id('model.revolve', 'c'), 7, 7, 0.5, 4.8, 8) + axis([7, 7, -1.5], [7, 7, 13.5], DARK, 1.3) + turn(7, 7, 11, 5.6),
  'model.hole': (() => {
    const [cx, cy, z] = [6, 6, 8.5]
    const mouth = disc(cx, cy, z, 4.3, NAVY, AMBER.right)
    const clip = id('model.hole', 'c')
    const [mx, my] = P([cx, cy, z])
    return (
      box([0.5, 0.5, 0.5], 11, 11, 8) +
      `<defs><clipPath id="${clip}"><ellipse cx="${f(mx)}" cy="${f(my)}" rx="4.3" ry="${f(4.3 * 0.577)}"/></clipPath></defs>` +
      mouth +
      `<g clip-path="url(#${clip})">${disc(cx, cy, z - 2.6, 4.3, '#1f6fc0', NAVY)}${disc(cx, cy, z - 2.6, 2.2, DEEP, NAVY)}</g>` +
      `<ellipse cx="${f(mx)}" cy="${f(my)}" rx="4.3" ry="${f(4.3 * 0.577)}" fill="none" stroke="${AMBER.right}" stroke-width="1.4"/>`
    )
  })(),
  'model.sweep': (() => {
    const path = curve((t) => {
      const a = (Math.PI / 2) * t
      return [0.5 + 10 * Math.sin(a), 10.5 - 10 * Math.cos(a), 1.5 + 6 * t] as V3
    }, 20)
    return tube(path, BLUE, 4.6) + face(quad([0.5, -1.4, -0.4], [0, 3.8, 0], [0, 0, 3.8]), AMBER.front, AMBER.edge, 1)
  })(),
  'model.loft': (() => {
    const [cx, cy] = P([6, 6, 11])
    const [a, b, c] = [P([1, 1, 0]), P([11, 1, 0]), P([11, 11, 0])]
    const g = id('model.loft', 'g')
    return (
      `<defs><linearGradient id="${g}" x1="0" x2="1"><stop offset="0" stop-color="${BLUE.top}"/><stop offset="0.5" stop-color="${BLUE.front}"/><stop offset="1" stop-color="${BLUE.right}"/></linearGradient></defs>` +
      `<path d="M${f(a[0])},${f(a[1])} L${f(b[0])},${f(b[1])} L${f(c[0])},${f(c[1])} L${f(cx + 3.6)},${f(cy)} A3.6,2.08 0 0 0 ${f(cx - 3.6)},${f(cy)} Z" fill="url(#${g})" stroke="${BLUE.edge}" stroke-width="0.8" stroke-linejoin="round"/>` +
      line3([[1, 1, 0], [11, 1, 0], [11, 11, 0]], AMBER.right, 1.6) +
      `<ellipse cx="${f(cx)}" cy="${f(cy)}" rx="3.6" ry="2.08" fill="${AMBER.top}" stroke="${AMBER.right}" stroke-width="1.4"/>`
    )
  })(),
  'model.pipe': (() => {
    const path: V3[] = [[0, 0, 2], [6, 6, 2], ...curve((t) => [6 + 4 * Math.sin((Math.PI / 2) * t), 6 + 4 * Math.sin((Math.PI / 2) * t), 2 + 5 * (1 - Math.cos((Math.PI / 2) * t))] as V3, 10), [10, 10, 12]]
    const [ex, ey] = P([10, 10, 12])
    return tube(path, BLUE, 4.6) + `<ellipse cx="${f(ex)}" cy="${f(ey)}" rx="2.7" ry="1.5" fill="${DEEP}" stroke="${AMBER.right}" stroke-width="1.3"/>`
  })(),
  'model.coil':
    helixFront(6, 6, 5.4, 0.5, 11.5, 2.5, false).map((s) => line3(s, BLUE.right, 1.4, 'opacity="0.5"')).join('') +
    helixFront(6, 6, 5.4, 0.5, 11.5, 2.5, true).map((s) => tube(s, BLUE, 1.9)).join(''),
  'model.thread':
    cylinder(id('model.thread', 'c'), 6, 6, 0.5, 4.4, 11) +
    [0, 1, 2, 3, 4].map((k) => line3(curve((t) => {
      const a = -2.36 + 3.14 * t
      return [6 + 4.4 * Math.cos(a), 6 + 4.4 * Math.sin(a), 1.4 + 2.1 * k + 1.0 * t]
    }, 12), AMBER.right, 1.3)).join(''),
  'create.wedge':
    face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [0.5, 0.5, 11.5]], BLUE.front, BLUE.edge) +
    face([[0.5, 0.5, 11.5], [11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [0.5, 11.5, 11.5]], BLUE.top, BLUE.edge),
  'model.bounding-solid': box([1.5, 1.5, 0.5], 6, 9, 4) + cylinder(id('model.bounding-solid', 'c'), 8, 8, 0.5, 3, 10) + ghostBox([0.5, 0.5, 0.5], 11, 11, 11, AMBER.right),
  'model.boundary-fill': ghostBox([-1, 3, 0], 10, 10, 9) + ghostBox([3, -1, 2], 10, 10, 9) + box([3, 3, 2], 6, 6, 7, AMBER),
  'model.cell-grid':
    box([0.5, 0.5, 0.5], 11, 11, 11) +
    [4.17, 7.83]
      .map(
        (k) =>
          line3([[k, 0.5, 0.5], [k, 0.5, 11.5], [k, 11.5, 11.5]], AMBER.right, 1) +
          line3([[0.5, 0.5, k], [11.5, 0.5, k], [11.5, 11.5, k]], AMBER.right, 1) +
          line3([[11.5, k, 0.5], [11.5, k, 11.5], [0.5, k, 11.5]], AMBER.right, 1),
      )
      .join(''),
  'model.rib':
    box([0.5, 0.5, 0.5], 11, 11, 2.5) + box([0.5, 9, 3], 11, 2.5, 9) +
    face([[6.8, 9, 3], [6.8, 2.5, 3], [6.8, 9, 10.5]], AMBER.right, AMBER.edge) +
    face([[5.2, 2.5, 3], [6.8, 2.5, 3], [6.8, 9, 10.5], [5.2, 9, 10.5]], AMBER.top, AMBER.edge),
  'model.web': box([0.5, 0.5, 0.5], 11, 11, 2.5) + [1.5, 5.2, 8.9].map((x) => box([x, 1.5, 3], 1.4, 9, 6, AMBER)).join(''),
  'model.emboss': box([0.5, 0.5, 0.5], 11, 11, 6) + box([5, 2.5, 6.5], 2, 7, 2, AMBER) + box([2.5, 5, 6.5], 7, 2, 2, AMBER),
  'model.dome': (() => {
    const [cx, cy] = P([6, 6, 6.5])
    const g = id('model.dome', 'g')
    return (
      box([0.5, 0.5, 0.5], 11, 11, 6) +
      `<defs><radialGradient id="${g}" cx="0.38" cy="0.3" r="0.8"><stop offset="0" stop-color="${AMBER.top}"/><stop offset="0.6" stop-color="${AMBER.front}"/><stop offset="1" stop-color="${AMBER.right}"/></radialGradient></defs>` +
      `<path d="M${f(cx - 5)},${f(cy)} A5,6 0 0 1 ${f(cx + 5)},${f(cy)} A5,2.9 0 0 1 ${f(cx - 5)},${f(cy)} Z" fill="url(#${g})" stroke="${AMBER.edge}" stroke-width="0.8"/>`
    )
  })(),
  'model.boss': box([0.5, 0.5, 0.5], 11, 11, 3) + cylinder(id('model.boss', 'c'), 6, 6, 3.5, 3.4, 7, AMBER) + disc(6, 6, 10.5, 1.5, NAVY, AMBER.edge),
  'model.lip': box([0.5, 0.5, 0.5], 11, 11, 7) + box([1.4, 1.4, 7.5], 9.2, 9.2, 1.6, AMBER) + face(quad([3, 3, 9.1], [6, 0, 0], [0, 6, 0]), NAVY, AMBER.edge),
  'model.snap-fit':
    box([0.5, 0.5, 0.5], 11, 11, 2.5) + box([5, 4, 3], 2, 2, 7.5, AMBER) +
    face([[5, 1.6, 8.5], [7, 1.6, 8.5], [7, 4, 10.5], [5, 4, 10.5]], AMBER.top, AMBER.edge) +
    face([[7, 4, 7.4], [7, 1.6, 8.5], [7, 4, 10.5]], AMBER.right, AMBER.edge),
  'model.rest': box([0.5, 6, 0.5], 11, 5.5, 10) + box([0.5, 0.5, 0.5], 11, 5.5, 5, { ...BLUE, top: AMBER.top }) + arrow([4, 3, 12], [4, 3, 6.2], AMBER.right, 1.4),
  'model.shaft-spline': (() => {
    const teeth = Array.from({ length: 32 }, (_, i): V3 => {
      const a = (i / 32) * Math.PI * 2
      const r = i % 4 < 2 ? 4.8 : 3.6
      return [6 + r * Math.cos(a), 6 + r * Math.sin(a), 10.5]
    })
    return cylinder(id('model.shaft-spline', 'c'), 6, 6, 0.5, 4.8, 10) + face(teeth, AMBER.top, AMBER.edge, 0.8) + disc(6, 6, 10.5, 1.4, NAVY, AMBER.edge)
  })(),

  // ── Solid › Modify ──────────────────────────────────────────────────────
  'model.vertex-chamfer': (() => {
    const c = 5
    return (
      face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 0.5, 11.5 - c], [11.5 - c, 0.5, 11.5], [0.5, 0.5, 11.5]], BLUE.front, BLUE.edge) +
      face([[11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 11.5], [11.5, 0.5 + c, 11.5], [11.5, 0.5, 11.5 - c]], BLUE.right, BLUE.edge) +
      face([[0.5, 0.5, 11.5], [11.5 - c, 0.5, 11.5], [11.5, 0.5 + c, 11.5], [11.5, 11.5, 11.5], [0.5, 11.5, 11.5]], BLUE.top, BLUE.edge) +
      face([[11.5 - c, 0.5, 11.5], [11.5, 0.5, 11.5 - c], [11.5, 0.5 + c, 11.5]], AMBER.front, AMBER.edge, 1)
    )
  })(),
  'model.draft':
    face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 4, 10.5], [0.5, 4, 10.5]], AMBER.front, AMBER.edge) +
    face([[11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 10.5], [11.5, 4, 10.5]], BLUE.right, BLUE.edge) +
    face([[0.5, 4, 10.5], [11.5, 4, 10.5], [11.5, 11.5, 10.5], [0.5, 11.5, 10.5]], BLUE.top, BLUE.edge) +
    line3([[0.5, 0.5, 0.5], [0.5, 0.5, 11]], DARK, 1, dash),
  'model.offset-face':
    box([0.5, 0.5, 0.5], 11, 11, 9, { ...BLUE, right: AMBER.right }) + line3([[8, 0.5, 0.5], [8, 0.5, 9.5], [8, 11.5, 9.5]], DARK, 1, dash) + arrow([8, 5, 9.5], [12.5, 5, 9.5], AMBER.edge, 1.3),
  'model.transform-face':
    face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 0.5, 6], [0.5, 0.5, 6]], BLUE.front, BLUE.edge) +
    face([[11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 11.5], [11.5, 0.5, 6]], BLUE.right, BLUE.edge) +
    face([[0.5, 0.5, 6], [11.5, 0.5, 6], [11.5, 11.5, 11.5], [0.5, 11.5, 11.5]], AMBER.top, AMBER.edge) +
    line3([[0.5, 0.5, 8.5], [11.5, 0.5, 8.5], [11.5, 11.5, 8.5]], DARK, 1, dash),
  'model.replace-face': (() => {
    const z = (x: number) => 7.5 + 2.6 * Math.sin(((x - 0.5) / 11) * Math.PI)
    const frontTop = curve((t) => [0.5 + 11 * t, 0.5, z(0.5 + 11 * t)] as V3, 12)
    const backTop = curve((t) => [11.5 - 11 * t, 11.5, z(11.5 - 11 * t)] as V3, 12)
    return (
      face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], ...[...frontTop].reverse()], BLUE.front, BLUE.edge) +
      face([[11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 7.5], [11.5, 0.5, 7.5]], BLUE.right, BLUE.edge) +
      face([...frontTop, ...backTop], AMBER.top, AMBER.edge) +
      line3([[0.5, 0.5, 7.5], [11.5, 0.5, 7.5]], DARK, 1, dash)
    )
  })(),
  'model.split-face':
    box([0.5, 0.5, 0.5], 11, 11, 9) + face(quad([0.5, 0.5, 9.5], [11, 0, 0], [0, 5.5, 0]), AMBER.top, AMBER.edge) + face(quad([11.5, 0.5, 0.5], [0, 5.5, 0], [0, 0, 9]), AMBER.right, AMBER.edge) +
    line3([[0.5, 6, 9.5], [11.5, 6, 9.5], [11.5, 6, 0.5]], DARK, 1.6),
  'model.delete-face':
    face(quad([0.5, 0.5, 0.5], [11, 0, 0], [0, 0, 9]), BLUE.front, BLUE.edge) + face(quad([11.5, 0.5, 0.5], [0, 11, 0], [0, 0, 9]), BLUE.right, BLUE.edge) +
    face(quad([0.5, 0.5, 9.5], [11, 0, 0], [0, 11, 0]), 'rgba(220,38,38,0.16)', RED.right, 1.1, dash) +
    line3([[3, 3, 9.5], [9, 9, 9.5]], RED.right, 1.8) + line3([[9, 3, 9.5], [3, 9, 9.5]], RED.right, 1.8),
  'model.split-body': box([0.5, 0.5, 0.5], 11, 11, 4.5) + plane([-1, -1, 5.8], [14, 0, 0], [0, 14, 0], 'ref') + box([0.5, 0.5, 7], 11, 11, 4.5, AMBER),
  'model.scale': box([0.5, 0.5, 0.5], 5, 5, 5) + ghostBox([0.5, 0.5, 0.5], 11, 11, 11, AMBER.right) + arrow([5.5, 0.5, 5.5], [11, 0.5, 11], AMBER.right, 1.4),
  'model.finger-joint':
    box([0.5, 0.5, 0.5], 9, 11, 2.5) + box([9.5, 0.5, 3], 2, 11, 8.5, AMBER) +
    [8.5, 4.5, 0.5].map((y) => box([9.5, y, 0.5], 2, 2.5, 2.5, AMBER)).join(''),
  'model.dogbone':
    box([0.5, 0.5, 0.5], 11, 11, 5) + face(quad([2.5, 2.5, 5.5], [7, 0, 0], [0, 7, 0]), NAVY, BLUE.edge) +
    [[2.5, 2.5], [9.5, 2.5], [9.5, 9.5], [2.5, 9.5]].map(([x, y]) => disc(x, y, 5.5, 1.5, NAVY, AMBER.right, 'stroke-width="1.2"')).join(''),
  'model.tab-slot':
    box([0.5, 0.5, 0.5], 11, 11, 2.5) + face(quad([3.5, 5, 3], [5, 0, 0], [0, 1.6, 0]), NAVY, BLUE.edge) +
    box([4.5, 5, 1.5], 3, 1.6, 4, AMBER) + box([2, 5, 5], 8, 1.6, 6.5, AMBER),
  'sheet.convert': ghostBox([0.5, 0.5, 0.5], 11, 11, 9) + sheet([[0.5, 1], [10, 1], ...bend(10, 2.5, 1.5, -90, 0), [11.5, 9.5]], 0.5, 11.5, () => AMBER),

  // ── Solid › Arrange ─────────────────────────────────────────────────────
  'model.align': box([0.5, 3, 0.5], 5, 6, 9) + box([7, 3, 3], 5, 6, 6.5, AMBER) + line3([[-1, 3, 9.5], [13, 3, 9.5]], DARK, 1, dash) + arrow([9.5, 3, 0], [9.5, 3, 2.6], AMBER.right, 1.3),
  'model.align-scan': box([0.5, 0.5, 0.5], 9, 9, 8) + mesh([3, 3, 3.5], [9, 0, 0], [0, 0, 8], 3, 3, GREY, 'rgba(148,163,184,0.22)') + mesh([12, 3, 3.5], [0, 9, 0], [0, 0, 8], 3, 3, GREY, 'rgba(148,163,184,0.22)'),
  'pattern.path': (() => {
    const at = (t: number): V3 => [0.5 + 11 * t, 6 + 4.5 * Math.sin(Math.PI * 2 * t), 0]
    return line3(curve(at), GREY, 1.2, dash) + [1, 0.67, 0.33, 0].map((t, i) => cylinder(id('pattern.path', String(i)), ...(at(t).slice(0, 2) as [number, number]), 0, 1.9, 4.5, t === 0 ? BLUE : AMBER)).join('')
  })(),

  // ── Configure ───────────────────────────────────────────────────────────
  'manage.parameters':
    ln(3, 18, 3, 10, PT, '', 1.6) + ln(21, 18, 21, 10, PT, '', 1.6) + ln(4, 14, 20, 14, PT, '', 1.8) + head(4, 14, Math.PI, PT, 3.6) + head(20, 14, 0, PT, 3.6) +
    rc(6.5, 3, 11, 7, A, '#fff7e6', 1.8) + ln(9, 6.5, 15, 6.5, A, '', 1.6),
  'manage.config-table': table(2.5, 3.5, 19, 17, 4, 3) + pa('M8.5 12.5 l1.6 1.6 l3 -3', '#20a35a', '', 1.8) + pa('M15 17.5 l1.6 1.6 l3 -3', '#20a35a', '', 1.8),
  'manage.configure':
    [6, 12, 18].map((y, i) => ln(3, y, 21, y, X, '', 2) + rg([8, 15, 11][i], y, 2.6, A, '#fff7e6', 2)).join(''),

  // ── Solid › Construct: planes ────────────────────────────────────────────
  'construct.plane': plane([0, 1, 1], [12, 0, 0], [0, 9, 8]) + arrow([6, 5.5, 5], [6, 2.6, 11.8], AMBER.edge, 1.6),
  'construct.offset-plane': plane([0.5, 0.5, 0.5], [11, 0, 0], [0, 11, 0], 'ref') + plane([0.5, 0.5, 8], [11, 0, 0], [0, 11, 0]) + arrow([11.5, 0.5, 0.5], [11.5, 0.5, 7.4], DARK, 1.2),
  'construct.angle-plane':
    plane([0.5, 0.5, 1], [11, 0, 0], [0, 11, 0], 'ref') + plane([0.5, 0.5, 1], [11, 0, 0], [0, 7.8, 7.8]) +
    line3(curve((t) => [11.5, 0.5 + 5 * Math.cos((Math.PI / 4) * t), 1 + 5 * Math.sin((Math.PI / 4) * t)] as V3, 8), DARK, 1.3),
  'construct.midplane': box([0.5, 0.5, 0.5], 2.5, 11, 9) + plane([6, -1, -0.5], [0, 13, 0], [0, 0, 11]) + box([9, 0.5, 0.5], 2.5, 11, 9),
  'construct.plane-two-edges': plane([0.5, 0.5, 1.5], [11, 0, 0], [0, 11, 8]) + line3([[0, 0.5, 1.5], [12, 0.5, 1.5]], BLUE.right, 2.6) + line3([[0, 11.5, 9.5], [12, 11.5, 9.5]], BLUE.right, 2.6),
  'construct.plane-axis-point': plane([0.5, 0.5, 1.5], [11, 0, 0], [0, 11, 8]) + axis([-1, 0.5, 1.5], [13, 0.5, 1.5], DARK, 1.6) + dot3([6, 11.5, 9.5], DARK, 2),
  'construct.plane-three-points': face([[1, 1, 2], [11.5, 2, 3], [4, 11.5, 11]], PLANE, AMBER.right, 1.1) + dot3([1, 1, 2], DARK, 1.9) + dot3([11.5, 2, 3], DARK, 1.9) + dot3([4, 11.5, 11], DARK, 1.9),
  'construct.tangent-plane': cylinder(id('construct.tangent-plane', 'c'), 5, 8.5, 0.5, 4, 10) + plane([-1, 4.5, 0], [13, 0, 0], [0, 0, 11.5]) + line3([[5, 4.5, 0.5], [5, 4.5, 10.5]], AMBER.edge, 1.6),
  'construct.plane-along-path': (() => {
    const path = (t: number): V3 => [0.5 + 11 * t, 6, 1.5 + 6 * Math.sin(Math.PI * t)]
    return line3(curve((t) => path(t * 0.5), 12), BLUE.right, 2.4) + plane([6, 1, 1.5], [0, 10, 0], [0, 0, 10]) + line3(curve((t) => path(0.5 + t * 0.5), 12), BLUE.right, 2.4) + dot3(path(0.5), DARK, 1.8)
  })(),
  'construct.perpendicular-plane': plane([0.5, 0.5, 1], [11, 0, 0], [0, 11, 0], 'ref') + plane([0.5, 6, 1], [11, 0, 0], [0, 0, 10]) + line3([[6, 6, 3], [6, 3.5, 3], [6, 3.5, 1]], DARK, 1.1),
  'construct.plane-point-line':
    line3([[-1.5, 6, 5], [6, 6, 5]], BLUE.right, 2.4) + plane([6, 1, 0], [0, 10, 0], [0, 0, 10]) + line3([[6, 6, 5], [13.5, 6, 5]], BLUE.right, 2.4) + dot3([6, 9.5, 8.5], DARK, 2) + line3([[6, 6, 7], [8, 6, 7], [8, 6, 5]], DARK, 1),

  // ── Solid › Construct: axes ──────────────────────────────────────────────
  'construct.axis': face(ring(6, 6, 1, 4.4), 'none', GREY, 1, dash) + axis([6, 6, -2], [6, 6, 11], AMBER.right, 2.6) + arrow([6, 6, 10.5], [6, 6, 14.8], AMBER.right, 2.4) + dot3([6, 6, 1], DARK, 1.9),
  'construct.axis-cylinder': cylinder(id('construct.axis-cylinder', 'c'), 6, 6, 0.5, 4.6, 10) + axis([6, 6, -1.5], [6, 6, 14], AMBER.edge, 2),
  'construct.axis-normal': plane([0.5, 0.5, 1.5], [11, 0, 0], [0, 11, 0], 'ref') + axis([6, 6, 1.5], [6, 6, 14], AMBER.right, 2.2) + dot3([6, 6, 1.5], DARK, 1.6) + line3([[6, 3.8, 1.5], [6, 3.8, 3.7], [6, 6, 3.7]], DARK, 1),
  'construct.axis-two-planes': plane([0.5, 6, 0], [11, 0, 0], [0, 0, 12], 'ref') + plane([6, 0.5, 0], [0, 11, 0], [0, 0, 12], 'ref') + axis([6, 6, -1], [6, 6, 13.5], AMBER.right, 2.4),
  'construct.axis-two-points': axis([-0.5, -0.5, -0.5], [12.5, 12.5, 12.5], AMBER.right, 2) + dot3([2, 2, 2], DARK, 2) + dot3([10, 10, 10], DARK, 2),
  'construct.axis-edge': box([1.5, 2, 0.5], 9, 9, 8) + axis([-1.5, 2, 8.5], [13.5, 2, 8.5], AMBER.right, 2) + line3([[1.5, 2, 8.5], [10.5, 2, 8.5]], AMBER.edge, 2.2),

  // ── Solid › Construct: points ────────────────────────────────────────────
  'construct.point': line3([[-3, 6, 6], [15, 6, 6]], GREY, 1.3) + line3([[6, -3, 6], [6, 15, 6]], GREY, 1.3) + line3([[6, 6, -2], [6, 6, 14]], GREY, 1.3) + dot3([6, 6, 6], AMBER.right, 3, '#fff'),
  'construct.point-vertex': box([0.5, 0.5, 0.5], 10, 10, 10) + line3([[10.5, 0.5, 10.5], [13.5, 0.5, 10.5]], GREY, 1) + line3([[10.5, 0.5, 10.5], [10.5, 0.5, 13.5]], GREY, 1) + dot3([10.5, 0.5, 10.5], AMBER.right, 2.6, '#fff'),
  'construct.point-two-edges': line3([[0, 6, 5], [12, 6, 5]], BLUE.right, 2.4) + line3([[6, 0, 1], [6, 12, 9]], BLUE.right, 2.4) + dot3([6, 6, 5], AMBER.right, 2.6, '#fff'),
  'construct.point-three-planes':
    plane([1, 1, 4], [10, 0, 0], [0, 10, 0], 'ref') + plane([6, 1, 0], [0, 10, 0], [0, 0, 10], 'ref') + plane([1, 6, 0], [10, 0, 0], [0, 0, 10], 'ref') + dot3([6, 6, 4], AMBER.right, 2.6, '#fff'),
  'construct.point-centre': ball(id('construct.point-centre', 'g'), 12, 12, 9) + `<ellipse cx="12" cy="12" rx="9" ry="3.2" fill="none" stroke="${BLUE.edge}" stroke-width="0.6" opacity="0.55"/>` + `<line x1="12" y1="12" x2="19.5" y2="7" stroke="${DARK}" stroke-width="1" stroke-dasharray="1.6 1.2"/>` + `<circle cx="12" cy="12" r="2.6" fill="${AMBER.right}" stroke="#fff" stroke-width="0.8"/>`,
  'construct.point-edge-plane':
    line3([[2, 2, -1], [4.6, 4.6, 4]], BLUE.right, 2.4) + plane([0.5, 0.5, 4], [11, 0, 0], [0, 11, 0], 'ref') + line3([[4.6, 4.6, 4], [9.5, 9.5, 13]], BLUE.right, 2.4) + dot3([4.6, 4.6, 4], AMBER.right, 2.6, '#fff'),
  'construct.point-along-path': (() => {
    const at = (t: number): V3 => [-0.5 + 13 * t, 2 + 8 * t, 1 + 8 * t + 3 * Math.sin(Math.PI * 2 * t)]
    return line3(curve(at), BLUE.right, 2.6) + dot3(at(0), DARK, 1.8) + dot3(at(1), DARK, 1.8) + dot3(at(0.62), AMBER.right, 3, '#fff')
  })(),
  'construct.point-average': (() => {
    const ps: V3[] = [[1, 2, 2], [10, 1, 3], [11, 10, 8], [2, 11, 10]]
    const c: V3 = [6, 6, 5.75]
    return ps.map((p) => line3([p, c], GREY, 1, dash)).join('') + ps.map((p) => dot3(p, DARK, 1.8)).join('') + dot3(c, AMBER.right, 2.6, '#fff')
  })(),

  // ── Surface › Forms ─────────────────────────────────────────────────────
  'surface.form': ball(id('surface.form', 'g'), 12, 12.5, 7.4) + ghostBox([-1, -1, -1], 14, 14, 14, AMBER.right) + ([[-1, -1, 13], [13, -1, 13], [13, -1, -1], [13, 13, 13], [-1, -1, -1]] as V3[]).map((v) => dot3(v, AMBER.right, 1.3)).join(''),
  'surface.form-pipe': tube([[0, 6, 3], [6, 6, 3], [8, 6, 6], [8, 6, 12]], BLUE, 5) + line3([[-1, 3, 0], [7, 3, 0], [11, 3, 5], [11, 3, 13]], AMBER.right, 1, dash) + line3([[-1, 9, 6], [5, 9, 6], [5, 9, 13]], AMBER.right, 1, dash),
  'surface.form-surface': surf((x, y) => 4 + 2.2 * Math.sin(x / 2.2) * Math.cos(y / 3)) + [[0.5, 0.5], [6, 0.5], [11.5, 0.5], [11.5, 6], [11.5, 11.5], [6, 6]].map(([x, y]) => dot3([x, y, 4 + 2.2 * Math.sin(x / 2.2) * Math.cos(y / 3) + 3], AMBER.right, 1.3)).join('') + line3([[0.5, 0.5, 7], [6, 0.5, 7], [11.5, 0.5, 7], [11.5, 6, 7], [11.5, 11.5, 7]], AMBER.right, 0.9, dash),
  'surface.weld-forms': ball(id('surface.weld-forms', 'a'), 8, 13, 5.6) + ball(id('surface.weld-forms', 'b'), 16.5, 10, 5.6) + `<path d="M12.6 7 C 11.8 10, 11.8 14, 12.6 17.4" fill="none" stroke="${AMBER.right}" stroke-width="2" stroke-dasharray="1.6 1.3"/>`,
  'surface.import-blender': ghostBox([3, 3, 0.5], 9, 9, 9, AMBER.right) + ball(id('surface.import-blender', 'g'), 14, 12, 4.6) + farrow(1, 4, 8.5, 8.5, A),
  'surface.export-blender': ghostBox([0, 0, 0.5], 9, 9, 9, AMBER.right) + ball(id('surface.export-blender', 'g'), 10, 14.5, 4.6) + farrow(14, 9, 22, 3.5, A),

  // ── Surface › Create ────────────────────────────────────────────────────
  'surface.extrude': (() => {
    const foot = curve((t) => [0.5 + 11 * t + 2 * Math.sin(Math.PI * 2 * t), 0.5 + 11 * t - 2 * Math.sin(Math.PI * 2 * t), 0.5] as V3, 16)
    const top = foot.map(([x, y]): V3 => [x, y, 8]).reverse()
    return face([...foot, ...top], BLUE.top, BLUE.edge, 0.9) + line3(foot, AMBER.right, 2.4) + arrow([11.5, 11.5, 8.5], [11.5, 11.5, 13], AMBER.right, 1.4)
  })(),
  'surface.revolve':
    `<path d="M4 6 C 4 12, 7.5 15.5, 8 19.5 L16 19.5 C 16.5 15.5, 20 12, 20 6 Z" fill="${BLUE.front}" stroke="${BLUE.edge}" stroke-width="0.8"/>` +
    `<ellipse cx="12" cy="6" rx="8" ry="2.6" fill="${BLUE.right}" stroke="${BLUE.edge}" stroke-width="0.8"/><ellipse cx="12" cy="19.5" rx="4" ry="1.2" fill="none" stroke="${BLUE.edge}" stroke-width="0.8"/>` +
    `<path d="M20 6 C 20 12, 16.5 15.5, 16 19.5" fill="none" stroke="${AMBER.right}" stroke-width="2.2"/>` + `<line x1="12" y1="1.5" x2="12" y2="23" stroke="${DARK}" stroke-width="1.1" ${dashdot}/>`,
  'surface.sweep': (() => {
    const path = curve((t) => {
      const a = (Math.PI / 2) * t
      return [0.5 + 10 * Math.sin(a), 10.5 - 10 * Math.cos(a), 0.5 + 3 * t] as V3
    }, 16)
    const top = path.map(([x, y, z]): V3 => [x, y, z + 6]).reverse()
    return face([...path, ...top], BLUE.top, BLUE.edge, 0.9) + line3(path, GREY, 1.2, dash) + line3([path[0], top[top.length - 1]], AMBER.right, 2.6)
  })(),
  'surface.loft': (() => {
    const lo = curve((t) => [0.5 + 11 * t, 1, 1 + 2 * Math.sin(Math.PI * 2 * t)] as V3, 16)
    const hi = curve((t) => [0.5 + 11 * t, 10, 9 - 2 * Math.sin(Math.PI * 2 * t)] as V3, 16)
    return face([...lo, ...[...hi].reverse()], BLUE.top, BLUE.edge, 0.9) + line3(lo, AMBER.right, 2.2) + line3(hi, AMBER.right, 2.2)
  })(),
  'surface.thicken': (() => {
    const z = wave(7, 1.6)
    const front = curve((t) => [0.5 + 11 * t, 0.5, z(0.5 + 11 * t)] as V3, 12)
    return (
      face([...front, ...[...front].reverse().map(([x, y, zz]): V3 => [x, y, zz - 3])], AMBER.front, AMBER.edge) +
      face([[11.5, 0.5, z(11.5)], [11.5, 11.5, z(11.5)], [11.5, 11.5, z(11.5) - 3], [11.5, 0.5, z(11.5) - 3]], AMBER.right, AMBER.edge) +
      surf((x) => z(x))
    )
  })(),
  'surface.boundary': (() => {
    const zf = wave(3, 1.5)
    const s = surf((x, y) => zf(x) + (y / 11.5) * 5 * Math.sin(((x - 0.5) / 11) * Math.PI), BLUE)
    const front = curve((t) => [0.5 + 11 * t, 0.5, zf(0.5 + 11 * t)] as V3, 12)
    const back = curve((t) => [0.5 + 11 * t, 11.5, zf(0.5 + 11 * t) + 5 * Math.sin(Math.PI * t)] as V3, 12)
    return s + line3(front, AMBER.right, 2) + line3(back, AMBER.right, 2) + line3([[0.5, 0.5, 3], [0.5, 11.5, 3]], AMBER.right, 2) + line3([[11.5, 0.5, 3], [11.5, 11.5, 3]], AMBER.right, 2)
  })(),
  'surface.patch':
    box([0.5, 0.5, 0.5], 11, 11, 7) + face(quad([0.5, 0.5, 7.5], [11, 0, 0], [0, 11, 0]), NAVY, BLUE.edge) +
    face(quad([0.5, 0.5, 11], [11, 0, 0], [0, 11, 0]), AMBER.top, AMBER.right, 1.1) + line3([[0.5, 0.5, 7.5], [0.5, 0.5, 11]], AMBER.right, 1, dash) + line3([[11.5, 0.5, 7.5], [11.5, 0.5, 11]], AMBER.right, 1, dash) + line3([[11.5, 11.5, 7.5], [11.5, 11.5, 11]], AMBER.right, 1, dash),
  'surface.offset': surf((x) => wave(1.5, 1.4)(x)) + line3([[3, 3, wave(1.5, 1.4)(3)], [3, 3, wave(8, 1.4)(3)]], DARK, 1, dash) + surf((x) => wave(8, 1.4)(x), AMBER),
  'surface.midsurface': ghostBox([0.5, 0.5, 0.5], 11, 11, 7) + face(quad([0.5, 0.5, 4], [11, 0, 0], [0, 11, 0]), AMBER.top, AMBER.right, 1.2),
  'surface.ruled': (() => {
    const lo = (t: number): V3 => [0.5 + 11 * t, 1, 1 + 2.2 * Math.sin(Math.PI * 2 * t)]
    const hi = (t: number): V3 => [0.5 + 11 * t, 10, 10]
    return face([...curve(lo, 16), ...curve(hi, 2).reverse()], 'rgba(199,216,253,0.7)', BLUE.edge, 0.8) + [0.15, 0.35, 0.55, 0.75].map((t) => line3([lo(t), hi(t)], BLUE.right, 0.9)).join('') + line3(curve(lo, 16), AMBER.right, 2.2) + line3([hi(0), hi(1)], AMBER.right, 2.2)
  })(),
  'surface.blend': (() => {
    const s: [number, number][] = curve((t) => {
      const u = 1 - t
      return [u * u * u * 4 + 3 * u * u * t * 7.5 + 3 * u * t * t * 4.5 + t * t * t * 8, u * u * u * 1 + 3 * u * u * t * 1 + 3 * u * t * t * 9 + t * t * t * 9, 0] as V3
    }, 6).map(([y, z]) => [y, z])
    const profile: [number, number][] = [[0.5, 1], ...s, [11.5, 9]]
    return sheet(profile, 0.5, 11.5, (i) => (i === 0 || i === profile.length - 2 ? BLUE : AMBER))
  })(),
  // ── Surface › Edit ──────────────────────────────────────────────────────
  'surface.trim': (() => {
    const z = sheetZ(1)
    const cut = curve((t) => {
      const [x, y] = [6 + 5.5 * Math.sin((Math.PI / 2) * t), 0.5 + 5.5 * (1 - Math.cos((Math.PI / 2) * t))]
      return [x, y, z(x, y)] as V3
    }, 12)
    return surf(z) + face([...cut, ...on(z, 11.5, 6, 11.5, 0.5), ...on(z, 11.5, 0.5, 6, 0.5)], 'rgba(254,226,226,0.92)', RED.right, 1.1, dash) + line3(cut, DARK, 1.8)
  })(),
  'surface.untrim': (() => {
    const z = sheetZ(1)
    const hole = curve((t) => {
      const [x, y] = [6 + 3.8 * Math.cos(t * Math.PI * 2), 6 + 3.8 * Math.sin(t * Math.PI * 2)]
      return [x, y, z(x, y)] as V3
    }, 24)
    return surf(z) + face(hole, 'rgba(253,230,138,0.95)', AMBER.right, 1.5, dash)
  })(),
  'surface.extend': (() => {
    const z = sheetZ(1)
    return surf(z, BLUE, 0.5, 7) + surf(z, { ...AMBER, top: 'rgba(253,230,138,0.8)', edge: AMBER.right }, 7, 12.5, 0.5, 11.5, dash) + line3(on(z, 7.5, 6, 12, 6, 4), AMBER.edge, 1.5) + dot3([12, 6, z(12, 6)], AMBER.edge, 1.3)
  })(),
  'surface.stitch': (() => {
    const z = sheetZ(1)
    return surf(z, BLUE, 0.5, 6) + surf(z, BLUE, 6, 11.5) + line3(on(z, 6, 0.5, 6, 11.5), AMBER.right, 3) + [2.5, 6, 9.5].map((y) => line3(on(z, 4.4, y - 1, 7.6, y + 1, 2), AMBER.right, 2)).join('')
  })(),
  'surface.unstitch': (() => {
    const z = sheetZ(1)
    return surf(z, BLUE, 0.5, 4.2) + surf(z, BLUE, 7.8, 11.5) + line3(on(z, 6, 0.5, 6, 11.5), RED.right, 2.6, dash)
  })(),
  'surface.reverse-normal': (() => {
    const z = sheetZ(2, 0.8)
    const c: V3 = [6, 6, z(6, 6)]
    return surf(z) + arrow(c, [6, 6, c[2] + 6], GREY, 1.2) + arrow(c, [6, 6, c[2] - 6.5], AMBER.right, 2.6)
  })(),
  'surface.fair': surf((x) => wave(4, 1.4)(x)) + line3(curve((t) => [0.5 + 11 * t, 0.5, wave(4, 1.4)(0.5 + 11 * t) + 0.7 * Math.sin(t * 40)] as V3, 40), GREY, 1, dash) + line3(curve((t) => [0.5 + 11 * t, 0.5, wave(4, 1.4)(0.5 + 11 * t)] as V3, 16), AMBER.right, 2),
  'surface.fillet': (() => {
    const arc = (x: number) => bend(7, 5.5, 5, -90, 0, 8).map(([y, z]): V3 => [x, y, z])
    return face(quad([0.5, 12, 5.5], [11, 0, 0], [0, 0, 7]), BLUE.front, BLUE.edge) + face([...arc(0.5), ...arc(11.5).reverse()], AMBER.top, AMBER.edge) + face(quad([0.5, 0.5, 0.5], [11, 0, 0], [0, 6.5, 0]), BLUE.top, BLUE.edge)
  })(),
  'surface.chamfer':
    face(quad([0.5, 12, 5.5], [11, 0, 0], [0, 0, 7]), BLUE.front, BLUE.edge) + face([[0.5, 7, 0.5], [11.5, 7, 0.5], [11.5, 12, 5.5], [0.5, 12, 5.5]], AMBER.front, AMBER.edge) + face(quad([0.5, 0.5, 0.5], [11, 0, 0], [0, 6.5, 0]), BLUE.top, BLUE.edge),
  'surface.match':
    face(quad([0, 0.5, 6], [5.5, 0, 0], [0, 11, 0]), BLUE.top, BLUE.edge) +
    face([[5.5, 0.5, 6], [8, 0.5, 4], [8, 11.5, 4], [5.5, 11.5, 6]], AMBER.top, AMBER.edge) + face(quad([8, 0.5, 4], [4, 0, 0], [0, 11, 0]), BLUE.top, BLUE.edge) + line3([[5.5, 0.5, 2], [5.5, 0.5, 4]], GREY, 1, dash),
  'surface.morph': (() => {
    const z = (x: number, y: number) => 0.5 + 0.45 * y + 6 * Math.exp(-((x - 6) ** 2 + (y - 6) ** 2) / 9)
    return surf(z, AMBER) + arrow([6, 6, z(6, 6) + 0.5], [6, 6, z(6, 6) + 5], AMBER.edge, 1.4)
  })(),
  'surface.reduce-mesh': mesh([0.5, 0.5, 0.5], [11, 0, 0], [0, 0, 11], 4, 4, GREY) + mesh([11.5, 0.5, 0.5], [0, 11, 0], [0, 0, 11], 1, 1, AMBER.edge, AMBER.right) + mesh([0.5, 0.5, 11.5], [11, 0, 0], [0, 11, 0], 1, 1, AMBER.edge, AMBER.top),
  'surface.convert-mesh': mesh([0.5, 0.5, 0.5], [11, 0, 0], [0, 0, 11], 4, 4, GREY) + face(quad([11.5, 0.5, 0.5], [0, 11, 0], [0, 0, 11]), BLUE.right, BLUE.edge) + face(quad([0.5, 0.5, 11.5], [11, 0, 0], [0, 11, 0]), BLUE.top, BLUE.edge),
  'surface.section-stack': `<circle cx="12" cy="12.5" r="9" fill="rgba(199,216,253,0.35)" stroke="${GREY}" stroke-width="0.9" stroke-dasharray="1.6 1.2"/>` + [[6, 6], [9.5, 8.4], [13, 9], [16.5, 8.4], [19.5, 6]].map(([y, rx]) => `<ellipse cx="12" cy="${y}" rx="${rx}" ry="${f(rx * 0.32)}" fill="none" stroke="${AMBER.right}" stroke-width="1.5"/>`).join(''),

  // ── Insert ──────────────────────────────────────────────────────────────
  'insert.mesh': mesh([1.5, 1.5, 0.5], [9, 0, 0], [0, 0, 9], 3, 3, BLUE.edge, BLUE.front) + mesh([10.5, 1.5, 0.5], [0, 9, 0], [0, 0, 9], 3, 3, BLUE.edge, BLUE.right) + mesh([1.5, 1.5, 9.5], [9, 0, 0], [0, 9, 0], 3, 3, BLUE.edge, BLUE.top) + farrow(1, 2, 7, 7, A),
  'insert.point-cloud': Array.from({ length: 34 }, (_, i) => {
    const a = i * 2.39996
    const r = 8.5 * Math.sqrt((i + 0.5) / 34)
    return `<circle cx="${f(12 + r * Math.cos(a))}" cy="${f(12 + r * Math.sin(a) * 0.9)}" r="1.05" fill="${i % 3 === 0 ? A : G}"/>`
  }).join(''),
  'insert.design': page(`<g transform="translate(4.4,7) scale(0.62)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>`) + farrow(23, 21, 16, 21, A, 2),
  'insert.slicer': [17, 14.6, 12.2, 9.8].map((y, i) => rc(4 + i, y, 16 - 2 * i, 2.2, BLUE.edge, i === 3 ? AMBER.front : BLUE.front, 0.6)).join('') + `<path d="M9 2 H15 V5 L12 8.6 L9 5 Z" fill="${DARK}"/>` + rc(2, 19.6, 20, 2, PT, 'none', 1.2),
  'insert.app': rc(10, 3, 12, 14, PT, 'rgba(148,163,184,0.14)', 1.5) + ln(10, 6.5, 22, 6.5, PT, '', 1.2) + `<g transform="translate(-1,6) scale(0.62)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>` + farrow(6, 8, 13.5, 12, A, 2),
  'insert.pcb':
    box([0, 0, 0.5], 12, 12, 1.2, GREEN_PAL) + box([2, 2, 1.7], 4, 4, 1.4, { top: '#334155', front: '#1e293b', right: '#0f172a', edge: '#020617' }) +
    box([7.5, 5, 1.7], 3, 5, 1, { top: '#334155', front: '#1e293b', right: '#0f172a', edge: '#020617' }) + [[2, 9], [4, 9], [9, 2], [11, 2]].map(([x, y]) => disc(x, y, 1.7, 0.7, AMBER.front, AMBER.edge)).join(''),
  'insert.canvas': `<rect x="3" y="4" width="18" height="16" rx="1" fill="#e0f2fe" stroke="${PT}" stroke-width="1.6"/><path d="M3.8 19.2 L9.5 11.5 L13 15.5 L15.8 12.5 L20.2 19.2 Z" fill="${G}"/><circle cx="16.5" cy="8.5" r="2" fill="${A}"/>`,
  'insert.decal': box([0.5, 0.5, 0.5], 11, 11, 11) + (() => {
    const c = id('insert.decal', 'c')
    return `<defs><clipPath id="${c}"><path d="${d3(quad([2.5, 0.5, 2.5], [7, 0, 0], [0, 0, 7]), true)}"/></clipPath></defs>` + face(quad([2.5, 0.5, 2.5], [7, 0, 0], [0, 0, 7]), '#e0f2fe', AMBER.right, 1.2) +
      `<g clip-path="url(#${c})">${face([[2.5, 0.5, 2.5], [5, 0.5, 6.5], [7, 0.5, 4], [9.5, 0.5, 2.5]], G, 'none', 0)}${dot3([7.5, 0.5, 7.5], A, 1.3)}</g>`
  })(),
  'insert.edit-canvas': `<rect x="2" y="6" width="15" height="13" rx="1" fill="#e0f2fe" stroke="${PT}" stroke-width="1.6"/><path d="M2.8 18.2 L7.5 12 L10.5 15.4 L13 13 L16.2 18.2 Z" fill="${G}"/>` + pencil,
  'insert.dxf': page(pa('M7 18 V11 H12 V15 H16', G, '', 1.6) + tx(12, 8.8, 'DXF', A, 5.6)),
  'insert.svg': page(pa('M7 18 C 8 11, 14 19, 16 11', G, '', 1.8) + ln(7, 18, 10, 14, X, '', 1) + sq(10, 14, PT, 2.2) + tx(12, 8.8, 'SVG', A, 5.6)),
  'insert.airfoil': sh('M2.5 13 C 5 7.5, 13 7, 21.5 12.6 C 13 15, 5 16, 2.5 13 Z') + ln(2.5, 13, 21.5, 12.6, X, dsh, 1.2),
  'insert.fastener': bolt('insert.fastener', 6, 6) + plusBadge,
  'insert.standard-parts': bolt('insert.standard-parts', 3, 7) + gear(10, 2, 0.5, 3.6, 8, AMBER, 1.6) + disc(11, 10, 0.5, 2.6, BLUE.top, BLUE.edge) + disc(11, 10, 0.5, 1.1, NAVY, BLUE.edge),
  'insert.part-size': bolt('insert.part-size', 5, 7) + `<path d="M18 4 V20" stroke="${A}" stroke-width="1.8"/>` + head(18, 3, -Math.PI / 2, A, 3.4) + head(18, 21, Math.PI / 2, A, 3.4),
  'insert.gear': gear(6, 6, 2, 6, 10, BLUE, 3),
  'insert.part': ghostBox([0.5, 0.5, 0.5], 11, 11, 4, GREY) + box([2.5, 2.5, 6], 7, 7, 5, AMBER) + arrow([6, 6, 11], [6, 6, 5.5], DARK, 1.3),
  'insert.edit-gear': gear(5, 5, 1, 5.5, 9, BLUE, 2.6) + pencil,
  'insert.pulley': (() => {
    const s = (z: number, r: number, pal: Palette) => cylinder(id('insert.pulley', String(z)), 6, 6, z, r, 2.4, pal)
    return s(0.5, 5.6, BLUE) + s(2.9, 4.2, AMBER) + s(5.3, 5.6, BLUE) + disc(6, 6, 7.7, 1.4, NAVY, BLUE.edge)
  })(),
  'insert.ordering-code': [3, 5, 6, 8.5, 10, 11, 13.5, 15, 17.5, 18.5, 20].map((x, i) => `<rect x="${x}" y="4" width="${i % 3 === 0 ? 1.4 : 0.8}" height="11" fill="${PT}"/>`).join('') + tx(12, 21.5, '#1234', A, 6),
  'insert.update-links': `<rect x="3" y="9" width="9" height="6" rx="3" fill="none" stroke="${G}" stroke-width="2.2"/><rect x="12" y="9" width="9" height="6" rx="3" fill="none" stroke="${G}" stroke-width="2.2"/>` + pa('M5 6 A 8 8 0 0 1 19 6', A, '', 1.8) + head(19.4, 6.6, 1.2, A, 3.2) + pa('M19 18 A 8 8 0 0 1 5 18', A, '', 1.8) + head(4.6, 17.4, -1.95, A, 3.2),
  'insert.break-link': `<path d="M9 9 H6 A3 3 0 0 0 6 15 H9" fill="none" stroke="${G}" stroke-width="2.2" stroke-linecap="round"/><path d="M15 9 H18 A3 3 0 0 1 18 15 H15" fill="none" stroke="${G}" stroke-width="2.2" stroke-linecap="round"/>` + pa('M11 5 L10 8 M13 19 L14 16 M12 3 V6 M12 18 V21', R, '', 1.6),

  // ── Inspect ─────────────────────────────────────────────────────────────
  'annotate.note': box([0.5, 2, 0.5], 8, 8, 7) + line3([[8.5, 2, 7.5], [11, 0, 11]], DARK, 1.1) + dot3([8.5, 2, 7.5], DARK, 1.2) + rc(12, 2.5, 10, 7.5, A, '#fff7e6', 1.5) + ln(14, 5, 20, 5, A, '', 1.2) + ln(14, 7.5, 18.5, 7.5, A, '', 1.2),
  'inspect.compare': box([0.5, 0.5, 0.5], 9, 9, 9) + ghostBox([2.5, 2.5, 2.5], 9, 9, 9, AMBER.right) + face(quad([9.5, 2.5, 2.5], [0, 7, 0], [0, 0, 7]), 'rgba(220,38,38,0.25)', RED.right, 0.8),
  'inspect.colours': box([0.5, 0.5, 0.5], 11, 11, 11, { top: '#ffe1a6', front: '#ff7a66', right: '#4ade80', edge: '#334155' }),
  'inspect.surface-types': cylinder(id('inspect.surface-types', 'c'), 8, 8, 0.5, 4, 9, GREEN_PAL) + box([0.5, 0.5, 0.5], 6, 11, 5) + disc(6, 3, 5.5, 1.6, AMBER.front, AMBER.edge),
  'inspect.socket-reach':
    box([0.5, 0.5, 0.5], 11, 11, 2.5) + box([0.5, 8.5, 3], 11, 3, 8) + box([0.5, 0.5, 3], 3, 8, 8) +
    cylinder(id('inspect.socket-reach', 'n'), 7, 5, 3, 1.6, 1.6, GREY_PAL) + cylinder(id('inspect.socket-reach', 's'), 7, 5, 5.2, 2.2, 8.5, AMBER),
  'inspect.bom': table(3, 3, 18, 18, 5, 2) + [1, 2, 3, 4].map((r) => `<circle cx="7.5" cy="${3 + 3.6 * r + 1.8}" r="1.3" fill="${G}"/>`).join(''),
  'inspect.review': box([0.5, 0.5, 0.5], 9, 9, 9) + lens + tickBadge,
  'inspect.zebra': (() => {
    const c = id('inspect.zebra', 'c')
    return `<defs><clipPath id="${c}"><circle cx="12" cy="12" r="9.5"/></clipPath></defs><circle cx="12" cy="12" r="9.5" fill="#fff"/>` +
      `<g clip-path="url(#${c})">${[0, 1, 2, 3, 4, 5, 6].map((k) => `<path d="M-2 ${k * 4 - 2} C 6 ${k * 4 + 3}, 16 ${k * 4 - 5}, 26 ${k * 4 + 1}" fill="none" stroke="#1e293b" stroke-width="2"/>`).join('')}</g><circle cx="12" cy="12" r="9.5" fill="none" stroke="${PT}" stroke-width="1.2"/>`
  })(),
  'inspect.curvature-map': (() => {
    const g = id('inspect.curvature-map', 'g')
    return `<defs><linearGradient id="${g}" x1="0" x2="1" y1="0" y2="1"><stop offset="0" stop-color="#e8472e"/><stop offset="0.35" stop-color="#f59e0b"/><stop offset="0.65" stop-color="#22c55e"/><stop offset="1" stop-color="#2f8fe0"/></linearGradient></defs>` +
      surf((x, y) => 1 + 0.45 * y + 2.6 * Math.sin(x / 3.5) * Math.cos(y / 4), { top: `url(#${g})`, front: '', right: '', edge: '#334155' })
  })(),
  'inspect.curvature-comb': (() => {
    const fy = (x: number) => 16 - 9 * Math.sin(((x - 2) / 20) * Math.PI) ** 2
    let teeth = ''
    let env = ''
    for (let i = 0; i <= 12; i++) {
      const x = 2 + (20 * i) / 12
      const k = 1.4 + 4.2 * Math.sin((i / 12) * Math.PI)
      teeth += ln(x, fy(x), x, fy(x) - k, A, '', 1)
      env += `${i ? 'L' : 'M'}${f(x)} ${f(fy(x) - k)} `
    }
    return teeth + pa(env, A, '', 1.4) + pa(Array.from({ length: 21 }, (_, i) => `${i ? 'L' : 'M'}${2 + i} ${f(fy(2 + i))}`).join(' '))
  })(),
  'inspect.isocurve': surf((x, y) => 3 + 2.5 * Math.sin(x / 3.2) * Math.cos(y / 4)) + [3.25, 6, 8.75].map((u) => line3(curve((t) => [u, 0.5 + 11 * t, 3 + 2.5 * Math.sin(u / 3.2) * Math.cos((0.5 + 11 * t) / 4)] as V3, 12), AMBER.right, 1.3)).join('') + [3.25, 6, 8.75].map((v) => line3(curve((t) => [0.5 + 11 * t, v, 3 + 2.5 * Math.sin((0.5 + 11 * t) / 3.2) * Math.cos(v / 4)] as V3, 12), AMBER.right, 1.3)).join(''),
  'inspect.control-net': (() => {
    const z = (x: number, y: number) => 3 + 2.5 * Math.sin(x / 3.2) * Math.cos(y / 4)
    let net = ''
    for (const u of [0.5, 4.2, 7.8, 11.5]) {
      net += line3([0.5, 4.2, 7.8, 11.5].map((v): V3 => [u, v, z(u, v) + 3]), GREY, 0.9, dash)
      net += line3([0.5, 4.2, 7.8, 11.5].map((v): V3 => [v, u, z(v, u) + 3]), GREY, 0.9, dash)
    }
    let ptsOut = ''
    for (const u of [0.5, 4.2, 7.8, 11.5]) for (const v of [0.5, 4.2, 7.8, 11.5]) {
      const [x, y] = P([u, v, z(u, v) + 3])
      ptsOut += `<rect x="${f(x - 1.1)}" y="${f(y - 1.1)}" width="2.2" height="2.2" fill="${AMBER.right}"/>`
    }
    return surf(z) + net + ptsOut
  })(),
  'inspect.min-radius': pa('M2 19 C 6 19, 9 18, 11 13 C 12 10, 13.5 9.5, 15 13 C 17 18, 19 19, 22 19') + rg(13, 12.6, 2.6, R, 'rgba(220,38,38,0.12)', 1.4) + dt(13, 12.6, R, 1),
  'inspect.environment-map': ball(id('inspect.environment-map', 'g'), 12, 12, 9.5, GREY_PAL) + `<path d="M6.5 8 h3.5 v4 h-3.5 Z M11 8 h3.5 v4 H11 Z" fill="#fff" opacity="0.9"/><path d="M5 15.5 Q 12 18, 19 15.5" fill="none" stroke="#fff" stroke-width="1.4" opacity="0.8"/>`,
  'inspect.continuity': pa('M2 17 C 6 17, 9 15, 12 11', G) + pa('M12 11 C 15 7, 18 6, 22 6', A) + ln(7.5, 16, 16.5, 6, X, dsh, 1.2) + dt(12, 11, PT, 2.2),
  'inspect.design': box([0.5, 0.5, 0.5], 9, 9, 9) + lens,
  'inspect.play-history': ln(2.5, 17, 21.5, 17, PT, '', 1.6) + [4, 9, 14, 19].map((x) => rc(x - 1.6, 14.5, 3.2, 5, PT, x === 14 ? A : 'rgba(148,163,184,0.25)', 1.1)).join('') + `<path d="M9 3 L17.5 8 L9 13 Z" fill="${A}"/>`,
  'inspect.dependents': rg(5, 6, 2.8, G, FILL, 2) + rg(5, 18, 2.8, G, FILL, 2) + rg(19, 12, 2.8, A, '#fff7e6', 2) + farrow(7.6, 7, 16.5, 11, PT, 1.4) + farrow(7.6, 17, 16.5, 13, PT, 1.4),
  'inspect.draft-analysis': (() => {
    return (
      face([[0.5, 0.5, 0.5], [11.5, 0.5, 0.5], [11.5, 3, 8.5], [0.5, 3, 8.5]], '#4ade80', '#14532d') +
      face([[11.5, 0.5, 0.5], [11.5, 11.5, 0.5], [11.5, 11.5, 8.5], [11.5, 3, 8.5]], '#ff7a66', '#7f1d1d') +
      face([[0.5, 3, 8.5], [11.5, 3, 8.5], [11.5, 11.5, 8.5], [0.5, 11.5, 8.5]], '#bbf7d0', '#14532d') +
      arrow([6, 7, 9], [6, 7, 14.5], DARK, 1.4)
    )
  })(),
  'inspect.access': box([0.5, 0.5, 0.5], 11, 11, 6) + face(quad([3, 3, 6.5], [5, 0, 0], [0, 5, 0]), NAVY, BLUE.edge) + cylinder(id('inspect.access', 't'), 5.5, 5.5, 8.5, 1.5, 5.5, AMBER) + arrow([9.5, 5.5, 13.5], [9.5, 5.5, 8.5], AMBER.edge, 1.2),
  'inspect.check-contact': box([0.5, 0.5, 0.5], 11, 11, 4.5) + box([3, 3, 5], 6, 6, 6, GREY_PAL) + face(quad([3, 3, 5], [6, 0, 0], [0, 6, 0]), 'none', AMBER.right, 1.8) + line3([[1.5, 1, 5], [1, -0.5, 6.5]], AMBER.right, 1.3) + line3([[10, 2, 5], [12.5, 1, 6.5]], AMBER.right, 1.3),
  'inspect.overhang': box([3.5, 3.5, 0.5], 5, 5, 6) + box([0.5, 0.5, 6.5], 11, 11, 3) + face(quad([0.5, 0.5, 6.5], [11, 0, 0], [0, 3, 0]), 'rgba(220,38,38,0.55)', RED.right, 1) + plane([-1, -1, 0.5], [14, 0, 0], [0, 14, 0], 'ref') + arrow([11.5, 0.5, 10], [11.5, 0.5, 14], DARK, 1.2),
  'inspect.thickness': (() => {
    const g = id('inspect.thickness', 'g')
    return `<defs><linearGradient id="${g}" x1="0" x2="1"><stop offset="0" stop-color="#22c55e"/><stop offset="0.6" stop-color="#f59e0b"/><stop offset="1" stop-color="#e8472e"/></linearGradient></defs>` +
      box([0.5, 0.5, 0.5], 11, 11, 9, { top: `url(#${g})`, front: `url(#${g})`, right: '#e8472e', edge: '#334155' }) + face(quad([3, 3, 9.5], [6, 0, 0], [0, 6, 0]), NAVY, '#334155') + line3([[0.5, 2, 9.5], [3, 2, 9.5]], DARK, 1.6)
  })(),

  // ── Annotate ────────────────────────────────────────────────────────────
  'annotate.plane': box([0.5, 4, 0.5], 9, 7, 6) + plane([0.5, 0.5, 2], [11, 0, 0], [0, 0, 11]) + line3([[2, 0.5, 9], [8, 0.5, 9]], AMBER.edge, 1.4) + line3([[2, 0.5, 7], [6, 0.5, 7]], AMBER.edge, 1.4),
  'annotate.dimension':
    box([0.5, 3, 0.5], 11, 8, 6) + line3([[0.5, 3, 0.5], [0.5, -1, 0.5]], DARK, 0.7) + line3([[11.5, 3, 0.5], [11.5, -1, 0.5]], DARK, 0.7) +
    arrow([6, -0.3, 0.5], [11.5, -0.3, 0.5], AMBER.right, 1.2) + arrow([6, -0.3, 0.5], [0.5, -0.3, 0.5], AMBER.right, 1.2) + rc(9.5, 15.5, 8, 5, A, '#fff7e6', 1.2) + ln(11.3, 18, 15.7, 18, A, '', 1.3),
  'annotate.gdt': box([0.5, 4, 0.5], 9, 7, 5) + rc(2, 2.5, 20, 7, PT, '#fff', 1.3) + ln(8.5, 2.5, 8.5, 9.5, PT, '', 1.1) + ln(16, 2.5, 16, 9.5, PT, '', 1.1) + rg(5.25, 6, 2.1, A, 'none', 1.2) + ln(5.25, 3.2, 5.25, 8.8, A, '', 1) + ln(2.6, 6, 7.9, 6, A, '', 1) + ln(10, 6, 14.5, 6, PT, '', 1.1) + tx(19, 8.4, 'A', PT, 6.5),
  'annotate.datum': box([0.5, 0.5, 0.5], 9, 9, 6) + `<path d="M13.4 13.5 L16.6 13.5 L15 11 Z" fill="${A}"/>` + ln(15, 11, 15, 8, PT, '', 1.2) + rc(11.5, 1.5, 7, 6.5, PT, '#fff', 1.3) + tx(15, 6.8, 'A', A, 6.5),
  'annotate.brush': box([0.5, 0.5, 0.5], 11, 11, 7) + `<path d="M5 13 C 8 9, 11 15, 15 10.5" fill="none" stroke="${AMBER.right}" stroke-width="2.4" stroke-linecap="round"/>` + `<path d="M15 10.5 L20.5 4 L22 5.5 L16.5 12 Z" fill="${DARK}"/>`,
  // ── Manage ──────────────────────────────────────────────────────────────
  'manage.parameter-graph': rg(5, 5, 2.6, A, '#fff7e6', 1.8) + rg(5, 19, 2.6, A, '#fff7e6', 1.8) + rg(13, 12, 2.6, G, FILL, 1.8) + rg(20, 5, 2.6, G, FILL, 1.8) + rg(20, 19, 2.6, G, FILL, 1.8) + ln(7.3, 6.2, 10.8, 10.6, PT, '', 1.2) + ln(7.3, 17.8, 10.8, 13.4, PT, '', 1.2) + ln(15.3, 10.6, 17.8, 6.4, PT, '', 1.2) + ln(15.3, 13.4, 17.8, 17.6, PT, '', 1.2),
  'manage.move-parameter': rc(3, 4, 13, 5, PT, 'rgba(148,163,184,0.18)', 1.4) + rc(3, 15, 13, 5, A, '#fff7e6', 1.6) + farrow(19, 7, 19, 17, A, 1.8),
  'manage.import-parameters': table(9, 4, 13, 16, 4, 2) + farrow(1.5, 12, 8, 12, A, 2),
  'manage.export-parameters': table(2, 4, 13, 16, 4, 2) + farrow(15.5, 12, 22.5, 12, A, 2),
  'manage.config-rules': table(2.5, 3.5, 19, 17, 4, 2) + pa('M13.5 9 H18 M13.5 13.3 H17 M13.5 17.6 H18.5', PT, '', 1.2) + pa('M5 12.4 l1.4 1.4 l2.6 -2.6 M5 16.7 l1.4 1.4 l2.6 -2.6', '#20a35a', '', 1.6),
  'manage.config-preview': table(2.5, 3.5, 13, 13, 4, 2) + `<path d="M9 17.5 C 12 13, 19 13, 22 17.5 C 19 22, 12 22, 9 17.5 Z" fill="#fff" stroke="${DARK}" stroke-width="1.5"/><circle cx="15.5" cy="17.5" r="2.2" fill="${A}"/>`,
  'manage.material': box([0.5, 0.5, 0.5], 11, 11, 11, GREY_PAL) + line3([[2, 0.5, 9], [9, 0.5, 2]], '#fff', 1.2) + line3([[11.5, 2, 9], [11.5, 9, 3]], '#fff', 1) + line3([[3, 2, 11.5], [8, 7, 11.5]], '#fff', 1.2),
  'manage.appearance': box([0.5, 0.5, 0.5], 9, 9, 9, { ...BLUE, top: AMBER.top, front: AMBER.front }) + `<path d="M14 9 C 16 5, 20 4, 22 2 C 21 5, 20 9, 16 11 Z" fill="${DARK}"/><circle cx="14.4" cy="11.6" r="1.6" fill="${A}"/>`,
  'manage.validate-material': box([0.5, 0.5, 0.5], 10, 10, 10, GREY_PAL) + tickBadge,
  'manage.local-library': rc(3, 4, 4, 16, G, FILL, 1.6) + rc(8.5, 4, 4, 16, A, '#fff7e6', 1.6) + `<path d="M14 5.5 L17.6 4.3 L22 19.2 L18.4 20.4 Z" fill="${FILL}" stroke="${G}" stroke-width="1.6" stroke-linejoin="round"/>` + ln(2, 21, 22, 21, PT, '', 1.6),
  'manage.export-library': rc(2.5, 6, 4, 14, G, FILL, 1.6) + rc(8, 6, 4, 14, A, '#fff7e6', 1.6) + ln(1.5, 21, 13.5, 21, PT, '', 1.6) + farrow(14, 13, 22.5, 13, A, 2),
  'manage.apply-library': rc(2.5, 3, 4, 10, A, '#fff7e6', 1.6) + farrow(8, 8, 13, 11, A, 1.8) + `<g transform="translate(9,9) scale(0.62)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>`,
  'manage.sheet-rules': sheet([[0.5, 1], [8, 1], ...bend(8, 3, 2, -90, 0), [10, 10]], 0.5, 11.5) + rc(13.5, 13.5, 9, 9, PT, '#fff', 1.2) + pa('M15 16 H21 M15 18 H20 M15 20 H21', PT, '', 1),
  'manage.plastic-rules': cylinder(id('manage.plastic-rules', 'c'), 6, 6, 0.5, 5, 8, { top: '#e9d5ff', front: '#c084fc', right: '#9333ea', edge: '#581c87' }) + rc(13.5, 13.5, 9, 9, PT, '#fff', 1.2) + pa('M15 16 H21 M15 18 H20 M15 20 H21', PT, '', 1),
  'manage.assign-plastic': cylinder(id('manage.assign-plastic', 'c'), 5, 5, 0.5, 4.5, 8, { top: '#e9d5ff', front: '#c084fc', right: '#9333ea', edge: '#581c87' }) + `<path d="M13 13 H20 L22.5 16.5 L20 20 H13 Z" fill="${A}" stroke="${AMBER.edge}" stroke-width="1"/><circle cx="15.2" cy="16.5" r="1.1" fill="#fff"/>`,
  'manage.units': rc(2, 8, 20, 8, PT, '#fff7e6', 1.5) + [4, 6, 8, 10, 12, 14, 16, 18, 20].map((x, i) => ln(x, 8, x, i % 2 === 0 ? 13 : 11, PT, '', 1)).join('') + tx(12, 5.6, 'mm', A, 6),
  'manage.compute-all': box([4, 4, 3], 5, 5, 5) + pa('M4 9 A 8.5 8.5 0 0 1 19.5 6', A, '', 2) + head(20, 6.8, 1.1, A, 3.6) + pa('M20 15 A 8.5 8.5 0 0 1 4.5 18', A, '', 2) + head(4, 17.2, -2.05, A, 3.6),
  'manage.checkpoint': ln(2, 16, 22, 16, PT, '', 1.6) + [5, 19].map((x) => dt(x, 16, PT, 1.6)).join('') + `<path d="M12 5 L16.5 9.5 L12 14 L7.5 9.5 Z" fill="${A}" stroke="${AMBER.edge}" stroke-width="1"/>` + ln(12, 14, 12, 16, A, '', 1.6),
  'manage.restore-checkpoint': `<path d="M14 4 L18 8 L14 12 L10 8 Z" fill="${A}" stroke="${AMBER.edge}" stroke-width="1"/>` + pa('M5 14 A 7 7 0 1 0 8 8', G, '', 2) + head(8.4, 7.3, -0.9, G, 3.6),

  // ── View ────────────────────────────────────────────────────────────────
  'view.restore-named': camera + pa('M19 21 A 4 4 0 1 0 15 17', A, '', 1.6) + head(14.6, 17.9, 2.1, A, 3),
  'view.save-named': camera + plusBadge,
  'view.rename-named': camera + `<path d="M13.6 22.2 L20.6 15.2 L22.8 17.4 L15.8 24.4 Z" fill="${AMBER.front}" stroke="${AMBER.edge}" stroke-width="0.8"/>`,
  'view.delete-named': camera + crossBadge,
  'view.list-named': `<g transform="translate(0,-4) scale(0.62)">${camera}</g><g transform="translate(9,3) scale(0.62)">${camera}</g>` + ln(3, 19, 21, 19, PT, '', 1.4) + ln(3, 22, 15, 22, PT, '', 1.4),
  'view.sketch-filters': `<path d="M3 4 H21 L14 12.5 V19 L10 21 V12.5 Z" fill="${FILL}" stroke="${PT}" stroke-width="1.6" stroke-linejoin="round"/>` + ln(15, 21, 22, 14, G, '', 2.2) + dt(15, 21, PT, 1.6) + dt(22, 14, PT, 1.6),
  'view.navigation-tool': rg(12, 12, 9, PT, 'rgba(148,163,184,0.15)', 1.6) + rg(12, 12, 3.4, A, '#fff7e6', 1.6) + [0, 1, 2, 3].map((k) => head(12 + 7.8 * Math.cos((k * Math.PI) / 2), 12 + 7.8 * Math.sin((k * Math.PI) / 2), (k * Math.PI) / 2, PT, 3)).join(''),
  'view.orbit': box([3, 3, 3], 6, 6, 6) + turn(6, 6, 6.5, 7.2, AMBER.right, 0.6, 5.2),
  'view.ground-shadow': `<ellipse cx="12" cy="20" rx="8.5" ry="2.6" fill="${DARK}" opacity="0.28"/>` + box([2.5, 2.5, 4], 7, 7, 7),
  'view.ribbon-tabs-only': rc(2, 3, 20, 18, PT, 'rgba(148,163,184,0.10)', 1.5) + rc(4, 5, 4.5, 3, A, '#fff7e6', 1.1) + rc(10, 5, 4.5, 3, PT, 'none', 1.1) + rc(16, 5, 4, 3, PT, 'none', 1.1) + ln(2, 9.5, 22, 9.5, PT, '', 1.3) + pa('M10 13.5 L12 15.5 L14 13.5', A, '', 1.8),
  'view.box-select': rc(2.5, 4, 19, 15, A, 'rgba(217,119,6,0.08)', 1.6, dsh) + `<g transform="translate(3,4) scale(0.45)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g><g transform="translate(11,6) scale(0.45)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>` + `<path d="M17 15 L17 23 L19 21 L20.6 24 L22 23.3 L20.5 20.4 L23 20.4 Z" fill="${PT}"/>`,
  'view.lasso-select': pa('M5 13 C 2 7, 9 2.5, 15 4 C 21 5.5, 22 12, 16 14 C 12 15.5, 8 16, 9 19', A, dsh, 1.8) + `<g transform="translate(7,4) scale(0.45)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>` + `<path d="M15 15 L15 23 L17 21 L18.6 24 L20 23.3 L18.5 20.4 L21 20.4 Z" fill="${PT}"/>`,
  'view.fit': box([1, 6, 1], 4, 4, 4) + box([8, 1, 2], 4, 4, 5) + `<path d="M2 7 V2 H7 M17 2 H22 V7 M22 17 V22 H17 M7 22 H2 V17" fill="none" stroke="${AMBER.right}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>`,
  'view.visual-style': (() => {
    const c = id('view.visual-style', 'c')
    return `<defs><clipPath id="${c}"><path d="M0 0 L24 24 H0 Z"/></clipPath></defs>` + ghostBox([0.5, 0.5, 0.5], 11, 11, 11, DARK) + `<g clip-path="url(#${c})">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>`
  })(),
  'view.navigation-bar': rc(2, 15, 20, 6, PT, 'rgba(148,163,184,0.15)', 1.4) + [5.5, 10, 14.5, 19].map((x, i) => rc(x - 1.6, 16.4, 3.2, 3.2, i === 1 ? A : PT, i === 1 ? '#fff7e6' : 'none', 1)).join('') + `<g transform="translate(5,-1) scale(0.55)">${box([0.5, 0.5, 0.5], 11, 11, 11)}</g>`,
  'view.browser': [4, 9.5, 15, 20].map((y, i) => ln(i === 0 ? 3 : 8, y, 21, y, i === 2 ? A : PT, '', 2)).join('') + pa('M4.5 6 V20 M4.5 9.5 H6.5 M4.5 15 H6.5 M4.5 20 H6.5', PT, '', 1.2),
  'view.history': ln(2, 12, 22, 12, PT, '', 1.8) + [4, 9, 14, 19].map((x, i) => rc(x - 2, 8.5, 4, 7, i === 3 ? A : PT, i === 3 ? '#fff7e6' : 'rgba(148,163,184,0.25)', 1.2)).join(''),

  // ── Sheet Metal ─────────────────────────────────────────────────────────
  'sheet.flange': sheet([[0.5, 1], [7.5, 1], ...bend(7.5, 3, 2, -90, 0), [9.5, 11.5]], 0.5, 11.5, (i) => (i === 0 ? BLUE : AMBER)),
  'sheet.path-flange':
    sheet([[0.5, 1], [9, 1]], 0.5, 11.5) + sheet([[9, 1], ...bend(9, 2.5, 1.5, -90, 0), [10.5, 9]], 0.5, 11.5, () => AMBER) + line3([[0.5, 0.5, 1], [11.5, 0.5, 1]], AMBER.right, 1.2, dash),
  'sheet.hem': sheet([[0.5, 2], [9.5, 2], ...bend(9.5, 3.4, 1.4, -90, 90, 8), [4, 4.8]], 0.5, 11.5, (i) => (i === 0 ? BLUE : AMBER)),
  'sheet.fold': sheet([[0.5, 1], [6, 1], [11.5, 7.5]], 0.5, 11.5, (i) => (i === 0 ? BLUE : AMBER)) + line3([[0.5, 6, 1], [11.5, 6, 1]], DARK, 1, dashdot) + turn(11.5, 7, 4.5, 2.4, AMBER.edge, 3.4, 5.6),
  'sheet.tab': box([3, 7.5, 0.5], 6, 4.5, 1.4, AMBER) + box([0.5, 0.5, 0.5], 11, 7, 1.4) + line3([[3, 7.5, 1.9], [9, 7.5, 1.9]], AMBER.edge, 1, dash),
  'sheet.perforate': sheet([[0.5, 2], [11.5, 2]], 0.5, 11.5) + [2.5, 5.5, 8.5].flatMap((x) => [2.5, 5.5, 8.5].map((y) => disc(x + 0.5, y + 0.5, 2, 1, (x + y) % 6 === 0 ? AMBER.right : NAVY, BLUE.edge))).join(''),
  'sheet.press-in': sheet([[0.5, 2], [11.5, 2]], 0.5, 11.5) + cylinder(id('sheet.press-in', 'c'), 6, 6, 2, 2.6, 4, AMBER) + disc(6, 6, 6, 1.2, NAVY, AMBER.edge) + disc(6, 6, 2, 3.6, 'none', AMBER.edge, 'stroke-dasharray="1.2 1"'),
  'sheet.jog': sheet([[0.5, 1], [4.5, 1], [7.5, 6], [11.5, 6]], 0.5, 11.5, (i) => (i === 1 ? AMBER : BLUE)),
  'sheet.recognize': box([0.5, 0.5, 0.5], 10, 10, 1.6) + box([0.5, 8.9, 2.1], 10, 1.6, 8) + lens,
  'sheet.unfold': sheet([[0.5, 1], [7, 1], ...bend(7, 3, 2, -90, 0), [9, 10]], 0.5, 11.5, () => GREY_PAL) + face(quad([0.5, 0.5, 0.6], [11, 0, 0], [0, 15, 0]), 'rgba(253,230,138,0.85)', AMBER.right, 1.2),
  'sheet.refold': face(quad([0.5, 0.5, 0.6], [11, 0, 0], [0, 15, 0]), 'none', GREY, 1, dash) + sheet([[0.5, 1], [7, 1], ...bend(7, 3, 2, -90, 0), [9, 10]], 0.5, 11.5, () => AMBER),
  'sheet.flat-pattern': sh('M8 2.5 H16 V8 H21.5 V16 H16 V21.5 H8 V16 H2.5 V8 H8 Z') + pa('M8 8 H16 V16 H8 Z', A, dsh, 1.6),
  'sheet.corner-join': sheet([[0.5, 1], [11, 1]], 0.5, 9) + face(quad([0.5, 11, 1], [8.5, 0, 0], [0, 0, 9]), BLUE.front, BLUE.edge) + face(quad([9, 0.5, 1], [0, 10.5, 0], [0, 0, 9]), BLUE.right, BLUE.edge) + line3([[9, 11, 1], [9, 11, 10]], AMBER.right, 2.6),
  'sheet.export-dxf': page(pa('M8.5 9 H11.5 V12 H15 V15 H11.5 V18 H8.5 Z', G, '', 1.3) + tx(12, 7, 'DXF', A, 5)) + farrow(17, 20, 23, 20, A, 1.8),
  'sheet.bend-table': table(2.5, 3, 19, 17, 4, 2) + pa('M6 15.5 H9 A2.5 2.5 0 0 0 11.5 13 V10.5', G, '', 1.6),

  // ── Weldments ───────────────────────────────────────────────────────────
  'weld.frame-member': hollowTop([0.5, 8, 0.5], 3.5, 3.5, 11, 0.8) + hollowRight([0.5, 0.5, 0.5], 11, 3.5, 3.5, 0.8, AMBER),
  'weld.weld':
    box([0.5, 0.5, 0.5], 11, 11, 2.5) + box([0.5, 6.5, 3], 11, 2, 8.5) +
    face([[0.5, 4.2, 3], [11.5, 4.2, 3], [11.5, 6.5, 5.3], [0.5, 6.5, 5.3]], AMBER.top, AMBER.edge) + face([[11.5, 4.2, 3], [11.5, 6.5, 3], [11.5, 6.5, 5.3]], AMBER.right, AMBER.edge) +
    [2.5, 5, 7.5, 10].map((x) => line3([[x, 4.6, 3.4], [x + 0.6, 5.5, 4.3], [x, 6.2, 5]], AMBER.edge, 0.7)).join(''),
  'weld.end-cap': hollowRight([0.5, 3, 3], 9.5, 5, 5, 0.9) + box([10, 2.2, 2.2], 1.4, 6.6, 6.6, AMBER),
  'weld.plate': box([0.5, 0.5, 0.5], 11, 11, 1.8, AMBER) + [[2, 2], [10, 2], [10, 10], [2, 10]].map(([x, y]) => disc(x, y, 2.3, 0.8, NAVY, AMBER.edge)).join('') + hollowTop([4, 4, 2.3], 4, 4, 9, 0.8),
  'weld.endplate': hollowTop([2, 4, 0.5], 4, 4, 0.01, 0) + box([0.5, 4, 4], 9, 4, 4) + box([9.5, 1, 1], 1.4, 10, 10, AMBER) + [[2.5, 2.5], [9.5, 2.5], [9.5, 9.5], [2.5, 9.5]].map(([y, z]) => dot3([10.9, y, z], DARK, 0.9)).join(''),
  'weld.gusset': face([[3.5, 1.5, 3.5], [10, 1.5, 3.5], [3.5, 1.5, 10]], AMBER.front, AMBER.edge) + face([[3.5, 1.5, 10], [10, 1.5, 3.5], [10, 2.7, 3.5], [3.5, 2.7, 10]], AMBER.top, AMBER.edge) + box([0.5, 0.5, 0.5], 3, 3, 11.5) + box([3.5, 0.5, 0.5], 8.5, 3, 3),
  'weld.rotate-member': hollowRight([0.5, 4, 4], 9, 4, 4, 0.8) + (() => {
    const ps = curve((t) => {
      const a = 0.3 + 4.6 * t
      return [11.5, 6 + 4.6 * Math.cos(a), 6 + 4.6 * Math.sin(a)] as V3
    }, 20)
    const [x1, y1] = P(ps[ps.length - 2])
    const [x2, y2] = P(ps[ps.length - 1])
    return line3(ps, AMBER.right, 1.6) + head(x2, y2, Math.atan2(y2 - y1, x2 - x1), AMBER.right)
  })(),
  'weld.trim-extend': ghostBox([4, 4, 11], 4, 4, 2.5, RED.right) + box([0, 4, 0.5], 12, 4, 3.5) + box([4, 4, 4], 4, 4, 2.5, AMBER) + box([4, 4, 6.5], 4, 4, 4.5),
  // ── Inspect and View (built) ────────────────────────────────────────────
  // (view.fit, view.visual-style are above; the DFM checks are in Inspect.)

  // ── Elsewhere: whole tools reached from another place ────────────────────
  'model.delete-step': ln(2, 13, 22, 13, PT, '', 1.6) + [5, 10, 15].map((x) => rc(x - 2, 9.5, 4, 7, PT, 'rgba(148,163,184,0.25)', 1.2)).join('') + rc(17.5, 9.5, 4, 7, R, 'rgba(220,38,38,0.15)', 1.3, dsh) + pa('M17 4 L22 9 M22 4 L17 9', R, '', 1.8),
  'sketch.report': page(pa('M7.5 10.5 l1.4 1.4 l2.4 -2.4 M7.5 15.5 l1.4 1.4 l2.4 -2.4', '#20a35a', '', 1.5) + ln(12.5, 11, 16.5, 11, PT, '', 1.3) + ln(12.5, 16, 16.5, 16, PT, '', 1.3) + rc(7, 4, 6, 3.5, A, '#fff7e6', 1)),

  // ── Sketch › Create: construction lines ─────────────────────────────────
  'sketch.draw.xline': xline(2.5, 19, 21.5, 5) + dt(12, 12, PT, 2.3),
  'sketch.draw.xline-horizontal': xline(2, 15, 22, 15) + dt(12, 15, PT, 2.1) + tx(12, 10.5, 'H'),
  'sketch.draw.xline-vertical': xline(14, 2, 14, 22) + dt(14, 12, PT, 2.1) + tx(7, 15, 'V'),
  'sketch.draw.xline-angle': ln(3, 19, 21, 19, G) + xline(3, 19, 19.5, 3.5) + pa('M11 19 A 8 8 0 0 0 8.7 13.3', A, '', 2),
  'sketch.draw.xline-parallel': ln(3, 18, 18, 6, G) + xline(6.5, 22, 22.5, 9) + dt(3, 18) + dt(18, 6),
  'sketch.draw.xline-perpendicular': ln(3, 19, 21, 19, G) + xline(12, 22, 12, 2) + pa('M12 15 H16 V19', A, '', 2),
  'sketch.draw.xline-tangent-point': rg(14, 14, 6, G, FILL) + dt(3, 3.5) + xline(2, 2.5, 22, 15.6) + dt(15.6, 8.3, A, 2.2),
  'sketch.draw.xline-tangent-curve': pa('M3 20 A 14 14 0 0 1 21 9') + xline(2.5, 9.5, 21.5, 16.5) + dt(11.2, 12.6, A, 2.4),
  'sketch.draw.xline-common-tangent': rg(7, 15, 4.5, G, FILL) + rg(17.5, 13, 3.4, G, FILL) + xline(2, 11.2, 22, 8.8) + dt(7.8, 10.6, A, 2) + dt(17.2, 9.6, A, 2),
  'sketch.draw.xline-bisector': ln(3, 20, 21, 20) + ln(3, 20, 18, 4) + xline(2, 20.6, 22, 10) + pa('M10.5 20 A 7.5 7.5 0 0 0 9.6 16.6 M9.4 15.6 A 7.5 7.5 0 0 0 8.2 14.3', A, '', 1.8),

  // ── Sketch › Create: the other shapes ───────────────────────────────────
  'sketch.draw.midpoint-line': ln(3, 18, 21, 6) + dt(3, 18) + dt(21, 6) + `<path d="M12 7.6 L15.2 13 H8.8 Z" fill="${A}"/>` + dt(12, 12, A, 2.2),
  'sketch.draw.rectangle-3pt': sh('M3 14 L12 3.5 L21 11 L12 21.5 Z') + dt(3, 14) + dt(12, 3.5) + dt(21, 11),
  'sketch.draw.rectangle-edge-centre': rc(3, 6, 18, 12) + dt(12, 18, A, 2.5) + dt(21, 6),
  'sketch.draw.rounded-rectangle': `<rect x="3" y="5.5" width="18" height="13" rx="4.2" fill="${FILL}" stroke="${G}" stroke-width="${W}"/>` + pa('M3 9.7 A 4.2 4.2 0 0 1 7.2 5.5', A, '', 2.6),
  'sketch.draw.circle-2pt': rg(12, 12, 9, G, FILL) + ln(3, 12, 21, 12, X, dsh, 1.6) + dt(3, 12) + dt(21, 12),
  'sketch.draw.circle-3pt': rg(12, 12, 9, G, FILL) + dt(3.6, 15.2) + dt(15.6, 3.8) + dt(19.2, 17.4),
  'sketch.draw.circle-2tan': ln(3, 21, 21, 21) + ln(3, 21, 3, 3) + rg(10.5, 13.5, 7.5, G, FILL) + dt(10.5, 21, A, 2.2) + dt(3, 13.5, A, 2.2),
  'sketch.draw.circle-3tan': sh('M2 21 L12 3 L22 21 Z', G, 'none') + rg(12, 15.2, 5.6, G, FILL) + dt(12, 21, A, 2) + dt(7.2, 12.4, A, 2) + dt(16.8, 12.4, A, 2),
  'sketch.draw.arc-tangent': ln(2.5, 18, 11, 18) + pa('M11 18 A 7 7 0 0 0 18 11 A 7 7 0 0 0 14 4.6') + dt(2.5, 18) + dt(11, 18, A, 2.4) + dt(14, 4.6),
  'sketch.draw.slot-overall': sh('M8 7 H16 A5 5 0 0 1 16 17 H8 A5 5 0 0 1 8 7 Z') + dt(3, 12, A, 2.1) + dt(21, 12, A, 2.1),
  'sketch.draw.slot-centre': sh('M8 7 H16 A5 5 0 0 1 16 17 H8 A5 5 0 0 1 8 7 Z') + dt(12, 12, A, 2.3) + dt(16, 12, PT, 1.9),
  'sketch.draw.slot-arc3': sh('M3.2 16.8 A 10.5 10.5 0 0 1 20.8 16.8 A 2.6 2.6 0 0 1 16.4 19.6 A 5.5 5.5 0 0 0 7.6 19.6 A 2.6 2.6 0 0 1 3.2 16.8 Z') + dt(5.4, 18.2, A, 1.6) + dt(12, 11.6, A, 1.6) + dt(18.6, 18.2, A, 1.6),
  'sketch.draw.slot-arc-centre': sh('M3.2 16.8 A 10.5 10.5 0 0 1 20.8 16.8 A 2.6 2.6 0 0 1 16.4 19.6 A 5.5 5.5 0 0 0 7.6 19.6 A 2.6 2.6 0 0 1 3.2 16.8 Z') + ln(12, 22.5, 5.4, 18.2, X, dsh, 1.2) + ln(12, 22.5, 18.6, 18.2, X, dsh, 1.2) + dt(12, 22.5, A, 1.8),
  'sketch.draw.polygon-circumscribed': rg(12, 12, 7.8, X, 'none', 1.4, dsh) + sh('M12 3 L19.8 7.5 L19.8 16.5 L12 21 L4.2 16.5 L4.2 7.5 Z', G, 'none') + dt(12, 12),
  'sketch.draw.polygon-edge': sh('M12 3 L20 7.5 L20 16.5 L12 21 L4 16.5 L4 7.5 Z') + ln(4, 16.5, 12, 21, A, '', 3) + dt(4, 16.5) + dt(12, 21),
  'sketch.draw.spline-fit': pa('M3 18 C 6 4, 10 4, 12 12 C 14 20, 18 20, 21 6') + dt(3, 18) + dt(8, 7) + dt(12, 12) + dt(16.5, 17) + dt(21, 6),
  'sketch.draw.spline-degree5': pa('M3 18 L6 5 L10 15 L14 4 L18 17 L21 6', X, dsh, 1.2) + pa('M3 18 C 6 6, 9 12, 12 10 C 15 8, 18 15, 21 6') + [[3, 18], [6, 5], [10, 15], [14, 4], [18, 17], [21, 6]].map(([x, y]) => sq(x, y, PT, 2.8)).join(''),
  'sketch.draw.infinite-line': ln(3.5, 20.5, 20.5, 3.5) + head(21.5, 2.5, -Math.PI / 4, G, 4) + head(2.5, 21.5, (3 * Math.PI) / 4, G, 4),
  'sketch.draw.ellipse': `<ellipse cx="12" cy="12" rx="9.5" ry="6" fill="${FILL}" stroke="${G}" stroke-width="${W}"/>` + ln(2.5, 12, 21.5, 12, X, dsh, 1.2) + ln(12, 6, 12, 18, X, dsh, 1.2) + dt(12, 12),
  'sketch.draw.conic': pa('M3 20 L12 3.5 L21 20', X, dsh, 1.2) + pa('M3 20 Q 12 3.5, 21 20') + dt(3, 20) + dt(21, 20) + dt(12, 11.5, A, 2.3),
  'sketch.draw.text': tx(12, 18, 'Aa', G, 15),
  'sketch.draw.crosshairs': ln(12, 2, 12, 22, X, cdsh, 1.6) + ln(2, 12, 22, 12, X, cdsh, 1.6) + rg(12, 12, 5, G, 'none', 2.2) + dt(12, 12, A, 2.2),
  'sketch.draw.divide-curve': pa('M3 18 C 7 3, 17 3, 21 18') + [[3, 18], [7, 9.3], [12, 6.8], [17, 9.3], [21, 18]].map(([x, y]) => dt(x, y, A, 2)).join(''),
  'sketch.draw.equation-curve': ln(2, 12, 22, 12, X, '', 1.2) + ln(3, 3, 3, 21, X, '', 1.2) + pa('M3 12 C 5 3, 8 3, 10 12 C 12 21, 15 21, 17 12 C 18.5 6, 20 5, 22 6'),

  // ── Sketch › Modify ─────────────────────────────────────────────────────
  'sketch.modify.transform': sh('M4 18 L11 18 L11 11 Z', X, 'none', 1.6) + sh('M11 13 L19 13 L19 5 Z', G) + farrow(7, 17, 13.5, 11.5, A, 1.8) + pa('M5 7 A 4 4 0 0 1 10 4', A, '', 1.6) + head(10.4, 4.2, 0.2, A, 3),
  'sketch.modify.clipboard': rc(3, 4, 13, 16, PT, 'rgba(148,163,184,0.14)', 1.5) + rc(6.5, 2.5, 6, 3, PT, '#fff', 1.2) + sh('M6 16 L11 9 L14 16 Z', G) + sh('M12 20 L17 13 L20 20 Z', A, 'rgba(217,119,6,0.15)'),
  'sketch.modify.group': `<rect x="2" y="2.5" width="20" height="19" rx="3" fill="none" stroke="${A}" stroke-width="1.8" ${dsh}/>` + rg(8, 8.5, 3, G, FILL, 2.2) + sh('M12.5 11 L19 11 L19 5.5 Z', G) + ln(5, 18, 19, 15.5),
  'sketch.modify.blend-curve': ln(2.5, 17, 8.5, 17) + ln(15.5, 7, 21.5, 7) + pa('M8.5 17 C 13 17, 11 7, 15.5 7', A) + dt(8.5, 17) + dt(15.5, 7),
  'sketch.modify.merge-lines': ln(3, 15, 10, 15) + ln(14, 15, 21, 15) + dt(10, 15) + dt(14, 15) + pa('M3 8.5 H21', A, '', 2.4) + pa('M10 10.5 L12 12.5 L14 10.5', A, '', 1.6),
  'sketch.modify.chamfer-angle': pa('M4 3 V12 L12 20 H21') + pa('M4 12 L12 20', A) + pa('M12 15 A 5 5 0 0 0 8.5 16.5', PT, '', 1.4),
  'sketch.modify.chamfer-two': pa('M4 3 V9 L15 20 H21') + pa('M4 9 L15 20', A) + ln(1.5, 9, 1.5, 20, PT, '', 1.2) + ln(4, 22.5, 15, 22.5, PT, '', 1.2),
  'sketch.modify.break': ln(3, 19, 10.4, 12.8) + ln(13.6, 10.2, 21, 4) + dt(3, 19) + dt(21, 4) + dt(10.4, 12.8, A, 2.5) + dt(13.6, 10.2, A, 2.5) + pa('M9 6 L15 17', R, dsh, 1.4),
  'sketch.modify.scale': sh('M3 21 L9 21 L9 15 Z', X, 'none', 1.6) + sh('M3 21 L20 21 L20 4 Z', G) + farrow(9, 15, 17, 7.5, A, 1.8),
  'sketch.modify.move': sh('M3 20 L9.5 20 L9.5 13.5 Z', X, 'none', 1.6) + sh('M12 11 L20 11 L20 3 Z', G) + farrow(7, 17.5, 13.5, 12.5, A, 1.8),

  // ── Sketch › Constrain ──────────────────────────────────────────────────
  'sketch.constrain.collinear': ln(2.5, 19, 9.5, 13) + ln(14.5, 8.7, 21.5, 2.7) + ln(9.5, 13, 14.5, 8.7, X, dsh, 1.4) + tx(17.5, 19.5, '≡', A, 10),
  'sketch.constrain.curvature': pa('M2 18 C 6 18, 9 16, 12 12', G) + pa('M12 12 C 15 8, 18 6, 22 6', G) + rg(16.4, 15.4, 5.6, A, 'none', 1.6) + dt(12, 12, PT, 2.1),
  'sketch.constrain.polygon': sh('M12 3 L20 7.5 L20 16.5 L12 21 L4 16.5 L4 7.5 Z') + pa('M15.2 4.2 L16.6 6.6 M21.6 12 H18.4 M15.2 19.8 L16.6 17.4 M8.8 19.8 L7.4 17.4 M2.4 12 H5.6 M8.8 4.2 L7.4 6.6', A, '', 1.8),
  'sketch.constrain.auto': rc(3, 8, 14, 11) + tx(10, 6.2, 'H', A, 6.5) + tx(19.5, 15.5, 'V', A, 6.5) + `<path d="M17.5 1.5 L15 7 H18 L15.5 12.5 L21.5 5.5 H18.5 L21 1.5 Z" fill="${A}"/>`,
  'sketch.constrain.auto-datum': ln(3, 21, 3, 3, X, cdsh, 1.4) + ln(3, 21, 21, 21, X, cdsh, 1.4) + rc(7.5, 7, 11, 9) + ln(3, 11.5, 7.5, 11.5, A, '', 1.4) + ln(13, 16, 13, 21, A, '', 1.4) + `<path d="M19 1.5 L16.5 6 H19 L17 10.5 L22.5 4.5 H20 L22 1.5 Z" fill="${A}"/>`,
  'sketch.constrain.constrainer': [[3, 3], [12.5, 3], [3, 12.5], [12.5, 12.5]].map(([x, y]) => rc(x, y, 8.5, 8.5, PT, 'rgba(148,163,184,0.12)', 1.2)).join('') + ln(4.6, 9.4, 9.9, 9.4, G, '', 1.8) + ln(17.3, 4.4, 17.3, 10, G, '', 1.8) + tx(7.3, 20.2, '=', A, 8) + rg(16.8, 16.8, 2.6, G, 'none', 1.6),

  // ── Sketch › Reference ──────────────────────────────────────────────────
  'sketch.ref.project': sketchPlane(0) + box([3, 3, 7], 7, 7, 4, GREY_PAL) + line3([[3, 3, 7], [3, 3, 0]], GREY, 0.9, dash) + line3([[10, 3, 7], [10, 3, 0]], GREY, 0.9, dash) + line3([[10, 10, 7], [10, 10, 0]], GREY, 0.9, dash) + face(quad([3, 3, 0], [7, 0, 0], [0, 7, 0]), 'none', AMBER.right, 1.8),
  'sketch.ref.intersect': box([3, 3, -2], 7, 7, 9, GREY_PAL) + face(quad([-1, -1, 3], [15, 0, 0], [0, 15, 0]), 'rgba(32,163,90,0.14)', GREEN, 1) + face(quad([3, 3, 3], [7, 0, 0], [0, 7, 0]), 'none', AMBER.right, 1.8) + face(quad([3, 3, 7], [7, 0, 0], [0, 7, 0]), GREY_PAL.top, GREY_PAL.edge) + face(quad([3, 3, 3], [7, 0, 0], [0, 0, 4]), GREY_PAL.front, GREY_PAL.edge) + face(quad([10, 3, 3], [0, 7, 0], [0, 0, 4]), GREY_PAL.right, GREY_PAL.edge),
  'sketch.ref.include-3d': box([2, 2, 2], 8, 8, 8, GREY_PAL) + line3([[2, 2, 10], [10, 2, 10], [10, 10, 10]], AMBER.right, 2.4) + dot3([2, 2, 10], DARK, 1.3) + dot3([10, 10, 10], DARK, 1.3),
  'sketch.ref.project-surface': surf((x, y) => 2 + 2 * Math.sin(x / 2.5) * Math.cos(y / 4), GREY_PAL) + line3(curve((t) => [1.5 + 9 * t, 6, 2 + 2 * Math.sin((1.5 + 9 * t) / 2.5) * Math.cos(6 / 4)] as V3, 16), AMBER.right, 2.2) + line3([[1.5, 6, 10], [10.5, 6, 10]], GREEN, 2) + line3([[6, 6, 10], [6, 6, 4.2]], GREY, 0.9, dash),
  'sketch.ref.intersection-curve': box([0.5, 0.5, 0.5], 11, 11, 5, GREY_PAL) + cylinder(id('sketch.ref.intersection-curve', 'c'), 6, 6, 3, 3.6, 8, GREY_PAL) + disc(6, 6, 5.5, 3.6, 'none', AMBER.right, 'stroke-width="2"'),
  'sketch.ref.spun-profile': cylinder(id('sketch.ref.spun-profile', 'c'), 6, 6, 0.5, 5, 10, GREY_PAL) + axis([6, 6, -1], [6, 6, 13], DARK, 1.1) + line3([[6, 1, 0.5], [6, 1, 10.5]], AMBER.right, 2.4),
  'sketch.ref.isoparametric': surf((x, y) => 3 + 2.5 * Math.sin(x / 3.2) * Math.cos(y / 4), GREY_PAL) + line3(curve((t) => [6, 0.5 + 11 * t, 3 + 2.5 * Math.sin(6 / 3.2) * Math.cos((0.5 + 11 * t) / 4)] as V3, 12), AMBER.right, 2.2),
  'sketch.ref.mesh-section': mesh([0.5, 0.5, 0.5], [11, 0, 0], [0, 0, 11], 4, 4, GREY) + mesh([11.5, 0.5, 0.5], [0, 11, 0], [0, 0, 11], 4, 4, GREY, 'rgba(148,163,184,0.3)') + line3([[0.5, 0.5, 6], [11.5, 0.5, 6], [11.5, 11.5, 6]], AMBER.right, 2.2),

  // ── Sketch › Exit ───────────────────────────────────────────────────────
  'sketch.finish-auto': pa('M3 13 L9 19 L21 5', '#20a35a', '', 3) + `<path d="M19.5 12.5 L17 18 H20 L17.5 23.5 L23.5 16.5 H20.5 L23 12.5 Z" fill="${A}"/>`,
} satisfies Record<string, string>

/** A tool glyph's name: the command id it draws. */
export type ToolGlyphName = keyof typeof TOOL_GLYPHS

/** A tool glyph as a whole 24 x 24 SVG document. */
export function toolGlyphSvg(name: string, size = 24): string {
  const inner = (TOOL_GLYPHS as Record<string, string>)[name] ?? ''
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">${inner}</svg>`
}
