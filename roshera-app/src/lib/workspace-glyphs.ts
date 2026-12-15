/**
 * The Assembly, Simulate and DFM workspaces' tool icons (Varun 2026-12-15:
 * "no ribbons for assembly / drawing / simulation / DFM?" ... "put all the
 * icons in"). The part tools' language (`./model-glyphs`): true isometric
 * solids lit from the upper left, blue the part, amber what the tool adds or
 * changes, red what is wrong or removed, dashed a reference, dark marks in
 * the text colour (`currentColor`). Each workspace adds its own marks:
 *
 *  - Assembly: two parts and what joins them -- the moving part amber, its
 *    motion an amber arrow (turns, slides);
 *  - Simulate: a cantilever beam -- held at its root by a hatched wall,
 *    loaded by amber arrows, coloured blue to red by its result;
 *  - DFM: the part with the problem area red, the process's tool or pull
 *    direction drawn beside it.
 *
 * Keyed by command id; merged into `./tool-glyphs` TOOL_GLYPHS, so the
 * ribbon, the palette and the review sheet draw the very same pictures.
 * Each is the inner markup of a 24 x 24 SVG; gradient ids start with the
 * glyph's key (dots made dashes).
 */

import { AMBER, BLUE, DARK, P, RED, arrow, box, cylinder, f, ghostBox, type Palette, type V3 } from './model-glyphs.ts'

// ── The kit ──────────────────────────────────────────────────────────────

const GREY: Palette = { top: '#e2e8f0', front: '#cbd5e1', right: '#94a3b8', edge: '#475569' }
const GREEN: Palette = { top: '#bbf7d0', front: '#4ade80', right: '#16a34a', edge: '#14532d' }
const NAVY = '#1e3a8a'
const A = AMBER.right
const R = RED.right
const G = '#16a34a'
const dash = 'stroke-dasharray="1.6 1.2"'
const dashdot = 'stroke-dasharray="3.6 1.4 1 1.4"'

const gid = (key: string, n: string) => `${key.replace(/\./g, '-')}-${n}`
const add = (a: V3, b: V3): V3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
const d3 = (ps: readonly V3[], closed = false) =>
  ps
    .map(P)
    .map(([x, y], i) => `${i ? 'L' : 'M'}${f(x)},${f(y)}`)
    .join(' ') + (closed ? ' Z' : '')
const line3 = (ps: readonly V3[], c: string, w = 1.4, extra = '') =>
  `<path d="${d3(ps)}" fill="none" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
const face = (ps: readonly V3[], fill: string, stroke: string, w = 0.8, extra = '') =>
  `<path d="${d3(ps, true)}" fill="${fill}" stroke="${stroke}" stroke-width="${w}" stroke-linejoin="round" ${extra}/>`
const quad = (o: V3, u: V3, v: V3): V3[] => [o, add(o, u), add(add(o, u), v), add(o, v)]
const curve = (fn: (t: number) => V3, n = 24): V3[] => Array.from({ length: n + 1 }, (_, i) => fn(i / n))
const ring = (cx: number, cy: number, z: number, r: number, a0 = 0, a1 = Math.PI * 2, n = 32): V3[] =>
  curve((t) => {
    const a = a0 + (a1 - a0) * t
    return [cx + r * Math.cos(a), cy + r * Math.sin(a), z]
  }, n)
const dot3 = (v: V3, c: string = DARK, r = 1.5) => {
  const [x, y] = P(v)
  return `<circle cx="${f(x)}" cy="${f(y)}" r="${r}" fill="${c}"/>`
}
/** A flat arrowhead at screen point (x, y), pointing at angle `a`. */
const head = (x: number, y: number, a: number, c: string, s = 2.8) =>
  `<path d="M${f(x)},${f(y)} L${f(x - s * Math.cos(a - 0.5))},${f(y - s * Math.sin(a - 0.5))} L${f(x - s * Math.cos(a + 0.5))},${f(y - s * Math.sin(a + 0.5))} Z" fill="${c}"/>`
/** A curved arrow round a horizontal circle: turning. */
function turn(cx: number, cy: number, z: number, r: number, c: string = A, a0 = 0.4, a1 = 4.6, w = 1.6): string {
  const ps = ring(cx, cy, z, r, a0, a1, 24)
  const [x1, y1] = P(ps[ps.length - 2])
  const [x2, y2] = P(ps[ps.length - 1])
  return line3(ps, c, w) + head(x2, y2, Math.atan2(y2 - y1, x2 - x1), c)
}
/** An arrow with a head at both ends, between model points. */
function both(a: V3, b: V3, c: string = A, w = 1.6): string {
  const [x1, y1] = P(a)
  const [x2, y2] = P(b)
  const ang = Math.atan2(y2 - y1, x2 - x1)
  return line3([a, b], c, w) + head(x2, y2, ang, c) + head(x1, y1, ang + Math.PI, c)
}
const ar = (a: V3, b: V3, c: string = A, w = 1.6) => arrow(a, b, c, w)

// Flat marks (screen space), for pages, charts and badges.
const ln = (x1: number, y1: number, x2: number, y2: number, c: string = DARK, w = 1.4, extra = '') =>
  `<line x1="${f(x1)}" y1="${f(y1)}" x2="${f(x2)}" y2="${f(y2)}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" ${extra}/>`
const pa = (d: string, c: string = DARK, w = 1.6, fill = 'none', extra = '') =>
  `<path d="${d}" fill="${fill}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
const ci = (x: number, y: number, r: number, c: string = DARK, w = 1.6, fill = 'none') => `<circle cx="${f(x)}" cy="${f(y)}" r="${f(r)}" fill="${fill}" stroke="${c}" stroke-width="${w}"/>`
const tx = (x: number, y: number, t: string, c: string = A, size = 7) =>
  `<text x="${f(x)}" y="${f(y)}" font-family="ui-sans-serif,system-ui,sans-serif" font-size="${size}" font-weight="800" fill="${c}" text-anchor="middle">${t}</text>`
const badge = (fill: string, mark: string) => `<circle cx="18.6" cy="18.6" r="4.4" fill="${fill}" stroke="#fff" stroke-width="0.9"/>${mark}`
const plus = badge(A, `<path d="M18.6 16 V21.2 M16 18.6 H21.2" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`)
const cross = badge(R, `<path d="M16.8 16.8 L20.4 20.4 M20.4 16.8 L16.8 20.4" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`)
const tick = badge(G, `<path d="M16.4 18.8 L18 20.4 L21 17" fill="none" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>`)
const play = badge(G, `<path d="M17.3 16.2 L21.2 18.6 L17.3 21 Z" fill="#fff"/>`)
const pencil = `<path d="M13.6 12.2 L20.6 5.2 L22.8 7.4 L15.8 14.4 Z" fill="${AMBER.front}" stroke="${AMBER.edge}" stroke-width="0.8" stroke-linejoin="round"/><path d="M13.6 12.2 L12.6 15.4 L15.8 14.4 Z" fill="${DARK}"/>`
/** A document page; `inner` is drawn on it. */
const page = (inner: string) =>
  `<path d="M4.5 2 H14.5 L19.5 7 V22 H4.5 Z" fill="rgba(148,163,184,0.14)" stroke="${DARK}" stroke-width="1.4" stroke-linejoin="round"/><path d="M14.5 2 V7 H19.5" fill="none" stroke="${DARK}" stroke-width="1.2" stroke-linejoin="round"/>` + inner
/** A table of rows. */
const table = (x: number, y: number, w: number, h: number, rows: number, cols: number) => {
  let s = `<rect x="${x}" y="${y}" width="${w}" height="${h}" fill="rgba(148,163,184,0.12)" stroke="${DARK}" stroke-width="1.3"/><rect x="${x}" y="${y}" width="${w}" height="${f(h / rows)}" fill="${A}" opacity="0.55"/>`
  for (let r = 1; r < rows; r++) s += ln(x, y + (h * r) / rows, x + w, y + (h * r) / rows, DARK, 0.8)
  for (let c = 1; c < cols; c++) s += ln(x + (w * c) / cols, y, x + (w * c) / cols, y + h, DARK, 0.8)
  return s
}

/** A gear lying flat, teeth round its rim. */
function gear(cx: number, cy: number, z: number, r: number, teeth: number, pal: Palette, h = 2): string {
  const n = teeth * 4
  const profile = (zz: number) =>
    Array.from({ length: n }, (_, i): V3 => {
      const a = (i / n) * Math.PI * 2
      const rr = i % 4 < 2 ? r : r * 0.78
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
  return sides + face(top, pal.top, pal.edge, 0.7) + face(ring(cx, cy, z + h, r * 0.26), NAVY, pal.edge, 0.7)
}
/** A shaded ball, centre on screen. */
const ball = (key: string, cx: number, cy: number, r: number, pal: Palette = AMBER) =>
  `<defs><radialGradient id="${gid(key, 'ball')}" cx="0.36" cy="0.32" r="0.75"><stop offset="0" stop-color="${pal.top}"/><stop offset="0.55" stop-color="${pal.front}"/><stop offset="1" stop-color="${pal.right}"/></radialGradient></defs>` +
  `<circle cx="${cx}" cy="${cy}" r="${r}" fill="url(#${gid(key, 'ball')})" stroke="${pal.edge}" stroke-width="0.8"/>`
/** A round bar along a model path. */
const tube = (ps: readonly V3[], pal: Palette = BLUE, w = 4) =>
  line3(ps, pal.edge, w + 1.2) + line3(ps, pal.right, w) + line3(ps, pal.front, w * 0.6) + `<g transform="translate(-0.4,-0.5)">${line3(ps, pal.top, w * 0.24)}</g>`

// ── Assembly: two parts and what joins them ─────────────────────────────

/** The base part: a plate. */
const plate = (pal: Palette = BLUE) => box([0, 0, 0], 12, 12, 2.5, pal)
/** A block standing on the plate. */
const block = (pal: Palette = AMBER, o: V3 = [3.5, 3.5, 2.5], a = 5, b = 5, c = 4) => box(o, a, b, c, pal)
/** A pin standing in the plate's middle. */
const pin = (key: string, pal: Palette = AMBER, h = 7, r = 2) => cylinder(gid(key, 'pin'), 6, 6, 2.5, r, h, pal)
/** Two blocks side by side, touching (a contact). */
const pair = (left: Palette = BLUE, right: Palette = AMBER) => box([0, 4, 0], 6, 6, 6, left) + box([6, 4, 0], 6, 6, 4, right)
const contact = (mark: string) => pair(BLUE, BLUE) + line3([[6, 4, 0], [6, 4, 4], [6, 10, 4]], A, 2.2) + mark
/** A hex nut lying flat. */
function nut(cx: number, cy: number, z: number, r: number, pal: Palette): string {
  const hex = (zz: number) => Array.from({ length: 6 }, (_, i): V3 => [cx + r * Math.cos((i * Math.PI) / 3 + 0.26), cy + r * Math.sin((i * Math.PI) / 3 + 0.26), zz])
  const lo = hex(z)
  const hi = hex(z + 2)
  let s = ''
  for (let i = 0; i < 6; i++) {
    const j = (i + 1) % 6
    const a = (i * Math.PI) / 3 + 0.26 + Math.PI / 6
    if (Math.cos(a) - Math.sin(a) > 0) s += face([lo[i], lo[j], hi[j], hi[i]], Math.cos(a) > Math.sin(a) + 0.9 ? pal.right : pal.front, pal.edge, 0.5)
  }
  return s + face(hi, pal.top, pal.edge, 0.7) + face(ring(cx, cy, z + 2, r * 0.45), NAVY, pal.edge, 0.6)
}

// ── Simulate: a cantilever beam ─────────────────────────────────────────

/** The beam's box: root at x = 0, tip at x = 12. */
const BEAM = { o: [0, 3.5, 4] as V3, a: 12, b: 5, c: 3.5 }
const beam = (pal: Palette = BLUE) => box(BEAM.o, BEAM.a, BEAM.b, BEAM.c, pal)
/** The beam's tip, top middle: where a load lands. */
const TIP: V3 = [11, 6, 7.5]
/** The wall the beam is held in: a hatched block face at x = 0. */
const wall = () =>
  face(quad([0, 1, 0.5], [0, 9, 0], [0, 0, 11]), 'rgba(148,163,184,0.25)', DARK, 1.1) +
  [0, 1, 2, 3, 4].map((i) => line3([[0, 1.6 + i * 1.8, 11.2], [0, 1.6 + i * 1.8 + 1.4, 12.6]], DARK, 1.1)).join('')
/** A load arrow coming down onto the beam's tip. */
const load = (at: V3 = TIP, c: string = A, len = 6) => ar(add(at, [0, 0, len]), at, c, 1.8)
/** The beam coloured by a result: blue at the root to red at the tip (or
 *  the bands given). */
function banded(key: string, stops: readonly string[] = ['#2563eb', '#06b6d4', '#22c55e', '#eab308', '#ef4444'], deform = 0): string {
  const g = gid(key, 'band')
  const [x0] = P([0, 3.5, 4])
  const [x1] = P([12, 8.5, 4])
  const defs = `<defs><linearGradient id="${g}" gradientUnits="userSpaceOnUse" x1="${f(x0)}" y1="0" x2="${f(x1)}" y2="0">${stops.map((c, i) => `<stop offset="${f(i / (stops.length - 1))}" stop-color="${c}"/>`).join('')}</linearGradient></defs>`
  // The beam bent down toward its tip by `deform`.
  const z = (x: number) => -deform * (x / 12) ** 2
  const n = 8
  const xs = Array.from({ length: n + 1 }, (_, i) => (12 * i) / n)
  const [y0, y1, z0, z1] = [3.5, 8.5, 4, 7.5]
  const frontFace: V3[] = [...xs.map((x): V3 => [x, y0, z0 + z(x)]), ...[...xs].reverse().map((x): V3 => [x, y0, z1 + z(x)])]
  const topFace: V3[] = [...xs.map((x): V3 => [x, y0, z1 + z(x)]), ...[...xs].reverse().map((x): V3 => [x, y1, z1 + z(x)])]
  const end: V3[] = [[12, y0, z0 + z(12)], [12, y1, z0 + z(12)], [12, y1, z1 + z(12)], [12, y0, z1 + z(12)]]
  return (
    defs +
    face(frontFace, `url(#${g})`, '#1e293b', 0.8) +
    face(topFace, `url(#${g})`, '#1e293b', 0.8, 'fill-opacity="0.75"') +
    face(end, stops[stops.length - 1], '#1e293b', 0.8, 'fill-opacity="0.85"')
  )
}
/** Triangles over the beam: its mesh. `fine` from x on, twice as dense. */
function meshed(c: string = DARK, fine = 12, w = 0.55): string {
  const [y0, z1] = [3.5, 7.5]
  let s = ''
  const cells = (xa: number, xb: number, step: number) => {
    for (let x = xa; x < xb - 1e-9; x += step) {
      s += line3([[x, y0, 4], [x, y0, z1]], c, w) + line3([[x, y0, 4], [x + step, y0, z1]], c, w)
      s += line3([[x, y0, z1], [x, 8.5, z1]], c, w) + line3([[x, y0, z1], [x + step, 8.5, z1]], c, w)
    }
  }
  cells(0, fine, 2)
  cells(fine, 12, 1)
  return s
}

// ── DFM: the part, its problem marked ────────────────────────────────────

/** A block with a pocket: the machined part most checks draw on. */
const part = (pal: Palette = BLUE) => box([0, 0, 0], 12, 12, 6, pal)
/** A tapered face (draft): the part's side leaning in as it rises. */
const drafted = (side: Palette) => {
  const t = 2
  return (
    face([[0, 0, 0], [12, 0, 0], [12 - t, t, 9], [t, t, 9]], side.front, side.edge) +
    face([[12, 0, 0], [12, 12, 0], [12 - t, 12 - t, 9], [12 - t, t, 9]], BLUE.right, BLUE.edge) +
    face([[t, t, 9], [12 - t, t, 9], [12 - t, 12 - t, 9], [t, 12 - t, 9]], BLUE.top, BLUE.edge)
  )
}
/** The direction a mould opens (or a printer builds): a dark arrow up. */
const pull = (from: V3 = [6, 6, 10], len = 5) => ar(from, add(from, [0, 0, len]), DARK, 1.5)
/** An end mill, standing above a point. */
const endMill = (key: string, cx: number, cy: number, z: number, pal: Palette = GREY, r = 1.6, h = 7) =>
  cylinder(gid(key, 'mill'), cx, cy, z, r, h, pal) + line3(curve((t) => [cx + r * Math.cos(t * 6), cy + r * Math.sin(t * 6), z + h * t], 12), pal.edge, 0.6)
/** A bent sheet (an L), its bend at the corner. */
function sheetL(bendPal: Palette = BLUE, flangePal: Palette = BLUE, flange = 9): string {
  const t = 1.2
  return (
    box([0, 0, 0], 12, 12, t, BLUE) +
    face([[0, 12, t], [12, 12, t], [12, 12, flange], [0, 12, flange]], flangePal.front, flangePal.edge) +
    line3([[0, 12, t], [12, 12, t]], bendPal.right, bendPal === BLUE ? 0.8 : 2.6)
  )
}
/** A process's part on its machine: a cylinder lying along x (turning). */
const lathePart = (key: string, pal: Palette = BLUE) =>
  `<defs><linearGradient id="${gid(key, 'bar')}" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stop-color="${pal.top}"/><stop offset="0.5" stop-color="${pal.front}"/><stop offset="1" stop-color="${pal.right}"/></linearGradient></defs>` +
  `<rect x="2.5" y="8.5" width="16" height="7" rx="1" fill="url(#${gid(key, 'bar')})" stroke="${pal.edge}" stroke-width="0.9"/><ellipse cx="18.5" cy="12" rx="1.8" ry="3.5" fill="${pal.top}" stroke="${pal.edge}" stroke-width="0.9"/>`
/** Printed layers. */
const layers = (n = 5, pal: Palette = BLUE) => Array.from({ length: n }, (_, i) => box([1 + i * 0.3, 2, i * 1.5], 9 - i * 0.6, 9, 1.5, pal)).join('')
/** A nozzle above, pointing down. */
const nozzle = (x = 15, y = 4) => pa(`M${x - 3} ${y - 2.5} H${x + 3} V${y} L${x + 0.8} ${y + 3.4} H${x - 0.8} L${x - 3} ${y} Z`, GREY.edge, 1.1, GREY.right)

/** The beam's front-bottom edge on screen, at model x. */
const edgeAt = (x: number) => P([x, BEAM.o[1], BEAM.o[2]])
/** A roller just under the beam's front-bottom edge, at model x. */
const roller = (x: number) => {
  const [sx, sy] = edgeAt(x)
  return ci(sx, sy + 1.5, 1.3, DARK, 1.2, 'rgba(148,163,184,0.45)')
}
/** A spring from under the beam's edge, at model x, down to the ground. */
const spring = (x: number) => {
  const [sx, sy] = edgeAt(x)
  const zig = [0, 1, 2, 3, 4, 5].map((i) => `L${f(sx + (i % 2 ? 1.4 : -1.4))} ${f(sy + 1.6 + i * 1.1)}`).join(' ')
  return pa(`M${f(sx)} ${f(sy)} V${f(sy + 1)} ${zig} L${f(sx)} ${f(sy + 8.4)}`, A, 1.4)
}
/** The ground under the beam (parallel to it on screen), from screen x0 to
 *  x1, `gap` below its front-bottom edge. */
const under = (x0: number, x1: number, gap: number) => {
  const [ax, ay] = edgeAt(0)
  const [bx, by] = edgeAt(12)
  const yAt = (x: number) => ay + ((by - ay) * (x - ax)) / (bx - ax) + gap
  return ln(x0, yAt(x0), x1, yAt(x1), DARK, 1.4)
}
/** A flat result bar, coloured in bands. */
const flatBars = (x: number, y: number, colours: readonly string[]) =>
  colours.map((c, i) => `<rect x="${f(x + (19 / colours.length) * i)}" y="${y}" width="${f(19 / colours.length)}" height="6" fill="${c}"/>`).join('') +
  `<rect x="${x}" y="${y}" width="19" height="6" fill="none" stroke="#1e293b" stroke-width="0.9"/>`

// ── The glyphs ───────────────────────────────────────────────────────────

export const WORKSPACE_GLYPHS = {
  // ── Assembly › Assemble ────────────────────────────────────────────────
  'asm.new': plate() + block(BLUE) + plus,
  'asm.open': plate() + block(BLUE) + pa('M14.5 4 H21.5 M14.5 7 H21.5 M14.5 10 H19', DARK, 1.4),
  'asm.add-part': plate() + box([3.5, 3.5, 7], 5, 5, 3.5, AMBER) + ar([6, 6, 6.4], [6, 6, 3.2], DARK, 1.3),
  'asm.remove-part': plate() + block(RED) + cross,
  'asm.insert-design': plate() + block(BLUE) + pa('M14 1 H19.5 L22.5 4 V11.5 H14 Z', DARK, 1.2, 'rgba(148,163,184,0.25)') + pa('M17 10 L13.2 14', A, 1.8) + `<path d="M12.2 15.2 L12.8 12 L15.4 14 Z" fill="${A}"/>`,
  'asm.standard-parts': plate() + nut(6, 6, 2.5, 3.6, AMBER) + cylinder('asm-standard-parts-bolt', 6, 6, 4.5, 1.3, 5, GREY),
  'asm.new-component': plate() + ghostBox([3.5, 3.5, 2.5], 5, 5, 4, A) + plus,
  'asm.pattern': plate() + box([0.8, 4, 2.5], 3, 4, 3, BLUE) + box([4.8, 4, 2.5], 3, 4, 3, AMBER) + box([8.8, 4, 2.5], 3, 4, 3, AMBER),
  'asm.mirror': plate() + box([1, 3.5, 2.5], 3.5, 5, 4, BLUE) + face(quad([6, 0, 2.5], [0, 12, 0], [0, 0, 7]), 'rgba(100,116,139,0.12)', '#64748b', 0.9, dash) + box([7.5, 3.5, 2.5], 3.5, 5, 4, AMBER),
  'asm.replace': box([0, 0, 0], 5.5, 5.5, 5.5, BLUE) + box([6.5, 6.5, 0], 5.5, 5.5, 5.5, AMBER) + pa('M5 4 C 9 1.5, 14 2, 16.5 5.5', A, 1.6) + `<path d="M17.6 7.2 L15 5.6 L17.6 4.2 Z" fill="${A}"/>` + pa('M18 20.5 C 14 22.5, 9 22, 7 18.6', A, 1.6) + `<path d="M5.9 17 L8.5 18.4 L6 20 Z" fill="${A}"/>`,
  'asm.move': plate() + ghostBox([1, 3.5, 2.5], 4, 5, 4) + box([7, 3.5, 2.5], 4, 5, 4, AMBER) + ar([3, 6, 8], [9, 6, 8], DARK, 1.6),
  'asm.rotate': plate() + box([4, 4, 2.5], 4, 4, 4, AMBER) + turn(6, 6, 8.5, 5.5, DARK),
  'asm.ground': plate() + block(BLUE) + pa('M3 21.5 H21', DARK, 1.6) + [4, 8, 12, 16, 20].map((x) => ln(x, 21.5, x - 2.4, 24, DARK, 1.2)).join(''),
  'asm.align': box([0, 6, 0], 5, 5, 7, BLUE) + box([7, 6, 0], 5, 5, 4, AMBER) + line3([[0, 6, 7], [12, 6, 7]], A, 1.4, dash) + ar([9.5, 8.5, 5.5], [9.5, 8.5, 7.6], A, 1.4),
  'asm.capture-position': plate() + block(BLUE) + pa('M17 2.5 V12', DARK, 1.4) + pa('M17 2.5 H22.5 L21 4.8 L22.5 7 H17 Z', A, 1, A),
  'asm.revert-position': plate() + ghostBox([1, 3.5, 2.5], 4, 5, 4) + box([7, 3.5, 2.5], 4, 5, 4, BLUE) + pa('M16.5 5.5 C 14 1.5, 7.5 1.5, 5.6 5.4', A, 1.6) + `<path d="M4.5 7.4 L4.6 4.2 L7.3 5.8 Z" fill="${A}"/>`,
  'asm.solve': plate() + block(BLUE) + pa('M15.5 3.5 A5 5 0 1 1 13.6 13.5', A, 1.8) + `<path d="M12.2 15.4 L13.2 11.8 L15.6 14.2 Z" fill="${A}"/>`,
  'asm.dof': box([2, 2, 2], 8, 8, 8, BLUE) + both([-2, 6, 6], [14, 6, 6], A, 1.6) + both([6, -2, 6], [6, 14, 6], A, 1.6) + both([6, 6, -1.5], [6, 6, 15], A, 1.6),

  // ── Assembly › Joints ──────────────────────────────────────────────────
  'asm.mate.fastened': plate() + block(AMBER) + dot3([4.8, 4.8, 6.5], DARK, 1.2) + dot3([7.2, 7.2, 6.5], DARK, 1.2) + dot3([7.2, 4.8, 6.5], DARK, 1.2) + dot3([4.8, 7.2, 6.5], DARK, 1.2),
  'asm.mate.revolute': plate() + pin('asm.mate.revolute', AMBER, 6) + box([5, 5, 7], 7, 2, 1.6, AMBER) + turn(6, 6, 10.2, 4.2, DARK),
  'asm.mate.slider': plate() + face(quad([0, 5, 2.5], [12, 0, 0], [0, 2, 0]), NAVY, BLUE.edge, 0.6) + box([3.5, 4, 2.5], 4, 4, 3.5, AMBER) + both([0.5, 6, 7.8], [11.5, 6, 7.8], DARK, 1.4),
  'asm.mate.cylindrical': plate() + pin('asm.mate.cylindrical', AMBER, 7) + turn(6, 6, 7, 4.3, DARK, 0.6, 4.2) + both([10.5, 1.5, 4], [10.5, 1.5, 12], DARK, 1.3),
  'asm.mate.planar': plate() + box([3.5, 3.5, 2.5], 5, 5, 1.6, AMBER) + both([-0.5, 6, 4.6], [12.5, 6, 4.6], DARK, 1.2) + both([6, -0.5, 4.6], [6, 12.5, 4.6], DARK, 1.2),
  'asm.mate.ball': plate() + face(ring(6, 6, 2.5, 3.6), NAVY, BLUE.edge, 0.7) + ball('asm.mate.ball', 12, 9.3, 4.4) + pa('M5.5 4.2 C 8 1.6, 16 1.6, 18.5 4.2', DARK, 1.3) + `<path d="M19.6 5.5 L17.6 4.6 L19.2 3 Z" fill="${DARK}"/>`,
  'asm.mate.pin-slot': plate() + face([...ring(3.5, 6, 2.5, 1.3, Math.PI / 2, (3 * Math.PI) / 2, 8), ...ring(8.5, 6, 2.5, 1.3, -Math.PI / 2, Math.PI / 2, 8)], NAVY, BLUE.edge, 0.6) + cylinder('asm-mate-pin-slot-pin', 5, 6, 2.5, 1.2, 6, AMBER) + both([2, 2, 9.5], [10, 2, 9.5], DARK, 1.3),
  'asm.mate.distance': box([0, 0, 0], 12, 12, 2, BLUE) + box([0, 0, 7], 12, 12, 2, AMBER) + both([12, 0, 2.2], [12, 0, 6.8], DARK, 1.3),
  'asm.mate.angle': box([0, 0, 0], 12, 12, 2, BLUE) + face([[0, 12, 2], [12, 12, 2], [12, 4, 10], [0, 4, 10]], AMBER.top, AMBER.edge) + pa('M19.6 13.8 A6 6 0 0 0 17.8 8.6', DARK, 1.4),
  'asm.mate.parallel': box([0, 0, 0], 12, 12, 2, BLUE) + box([3, 3, 6], 9, 9, 2, AMBER) + pa('M2.5 6 L5.5 1.5 M5.5 6 L8.5 1.5', DARK, 1.6),
  'asm.mate.tangent': box([0, 0, 0], 12, 12, 2.5, BLUE) + tube([[0.5, 6, 5.5], [11.5, 6, 5.5]], AMBER, 6) + dot3([6, 6, 2.5], DARK, 1.3),
  'asm.mate.gear': gear(4, 8, 0, 4.4, 10, BLUE) + gear(10.6, 2.6, 0, 3.2, 8, AMBER) + turn(4, 8, 3.5, 5.6, DARK, 1, 2.6, 1.2) + turn(10.6, 2.6, 3, 4.2, A, 4.8, 3.2, 1.2),
  'asm.mate.rack-pinion': box([0, 7, 0], 12, 3, 2.5, BLUE) + [1, 3, 5, 7, 9, 11].map((x) => box([x - 0.5, 7, 2.5], 1, 3, 1, BLUE)).join('') + gear(6, 3.5, 2, 3.4, 9, AMBER) + both([1, 11, 5], [11, 11, 5], DARK, 1.3),
  'asm.mate.screw': cylinder('asm-mate-screw-rod', 6, 6, 0, 1.6, 12, GREY) + line3(curve((t) => [6 + 1.7 * Math.cos(t * 26), 6 + 1.7 * Math.sin(t * 26), 1 + 10 * t], 60), GREY.edge, 0.6) + nut(6, 6, 5, 3.6, AMBER) + turn(6, 6, 9.4, 4.4, DARK, 0.8, 3.6, 1.2),
  'asm.mate.cam': plate() + face(curve((t) => {
    const a = t * Math.PI * 2
    const r = 3 + 1.8 * Math.max(0, Math.cos(a))
    return [6 + r * Math.cos(a), 6 + r * Math.sin(a), 5]
  }, 32), AMBER.top, AMBER.edge, 0.9) + box([10, 5, 5], 2, 2, 6, GREY) + turn(6, 6, 5.6, 1.4, DARK, 0.2, 5, 1.1),
  'asm.mate.path': plate() + line3(curve((t) => [1 + 10 * t, 2 + 8 * t, 2.5 + 3 * Math.sin(t * Math.PI)], 20), A, 1.8, dash) + box([4.5, 5, 5], 2.6, 2.6, 2.6, AMBER),
  'asm.mate.symmetric': plate() + box([1, 3.5, 2.5], 3.5, 5, 4, AMBER) + box([7.5, 3.5, 2.5], 3.5, 5, 4, AMBER) + line3([[6, -1, 2.5], [6, 13, 2.5]], DARK, 1.3, dashdot),
  'asm.mate.coincident': box([0, 0, 0], 12, 12, 2.5, BLUE) + box([3, 3, 2.5], 6, 6, 4, BLUE) + face(quad([3, 3, 2.5], [6, 0, 0], [0, 6, 0]), 'none', A, 2.2),
  'asm.mate.concentric': cylinder('asm-mate-concentric-a', 6, 6, 0, 6, 4, BLUE) + face(ring(6, 6, 4, 3.4), NAVY, BLUE.edge, 0.6) + cylinder('asm-mate-concentric-b', 6, 6, 1, 3, 10, AMBER) + line3([[6, 6, -2], [6, 6, 15]], DARK, 1.2, dashdot),
  'asm.rigid-group': pair(BLUE, AMBER) + `<rect x="1.5" y="1.5" width="21" height="21" rx="3" fill="none" stroke="${A}" stroke-width="1.6" ${dash}/>`,
  'asm.as-built': pair(BLUE, AMBER) + dot3([6, 7, 4], A, 2.4) + dot3([6, 7, 4], '#fff', 0.9),
  'asm.joint-origin': box([0, 0, 0], 10, 10, 4, BLUE) + ar([5, 5, 4], [12, 5, 4], R, 1.5) + ar([5, 5, 4], [5, 12.5, 4], G, 1.5) + ar([5, 5, 4], [5, 5, 12], A, 1.5) + dot3([5, 5, 4], DARK, 1.3),
  'asm.mate.limits': plate() + pin('asm.mate.limits', AMBER, 5) + turn(6, 6, 9, 4.6, DARK, 0.6, 4.0) + line3([[6 + 3.4 * Math.cos(0.6), 6 + 3.4 * Math.sin(0.6), 9], [6 + 5.8 * Math.cos(0.6), 6 + 5.8 * Math.sin(0.6), 9]], R, 2) + line3([[6 + 3.4 * Math.cos(4.0), 6 + 3.4 * Math.sin(4.0), 9], [6 + 5.8 * Math.cos(4.0), 6 + 5.8 * Math.sin(4.0), 9]], R, 2),
  'asm.mate.edit': plate() + pin('asm.mate.edit', AMBER, 6) + turn(6, 6, 9.5, 4.2, DARK, 1.5, 5.2) + pencil,
  'asm.mate.delete': plate() + pin('asm.mate.delete', BLUE, 6) + turn(6, 6, 9.5, 4.2, DARK, 1.5, 5.2) + cross,

  // ── Assembly › Motion ──────────────────────────────────────────────────
  'asm.drive': plate() + pin('asm.drive', BLUE, 4) + box([5, 5, 6.5], 7, 2, 1.6, AMBER) + turn(6, 6, 9, 5, A, 0.4, 4.4, 2) + play,
  'asm.motion-study': plate() + block(AMBER, [5, 3.5, 2.5], 4, 5, 4) + ln(2, 9, 6, 9, DARK, 1.2) + ln(1.5, 11.5, 5.5, 11.5, DARK, 1.2) + ln(2.5, 14, 6.5, 14, DARK, 1.2) + play,
  'asm.explode': box([3.5, 3.5, 0], 5, 5, 3, BLUE) + box([3.5, 3.5, 6.5], 5, 5, 3, AMBER) + box([3.5, 3.5, 12], 5, 5, 1.5, AMBER) + ar([10, 10, 3.5], [10, 10, 6], DARK, 1.2) + ar([10, 10, 9.6], [10, 10, 12], DARK, 1.2),
  'asm.motion-trace': plate() + line3(curve((t) => [1 + 10 * t, 6, 3 + 7 * Math.sin(t * Math.PI)], 20), A, 1.8, 'stroke-dasharray="0.4 2"') + ball('asm.motion-trace', 17, 9.8, 2.2) + dot3([1, 6, 3], DARK, 1.1),

  // ── Assembly › Check ───────────────────────────────────────────────────
  'asm.clearance': box([0, 4, 0], 5, 6, 6, BLUE) + box([8, 4, 0], 4, 6, 6, BLUE) + both([5.2, 4, 3], [7.8, 4, 3], A, 1.4) + tick,
  'asm.certify': plate() + block(BLUE) + `<circle cx="18" cy="6" r="4.6" fill="${G}" stroke="#fff" stroke-width="0.9"/><path d="M15.9 6.1 L17.4 7.6 L20.2 4.6" fill="none" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/><path d="M15.6 9.8 L14.6 13.2 L16.6 12.4 L17.4 14.3 L18 10.6 Z" fill="${G}"/>`,
  'asm.contact.enable': contact(tick),
  'asm.contact.new-set': contact(plus),
  'asm.contact.edit-set': contact(pencil),
  'asm.contact.list-sets': contact(pa('M15 3 H22 M15 6 H22 M15 9 H20', DARK, 1.4)),
  'asm.contact.disable': contact(cross),
  'asm.bom': table(2.5, 3.5, 19, 17, 5, 3),
  'asm.mass': plate() + block(BLUE) + `<circle cx="17.5" cy="7" r="4" fill="#fff" stroke="${DARK}" stroke-width="1.3"/><path d="M17.5 3 A4 4 0 0 1 21.5 7 H17.5 Z M17.5 11 A4 4 0 0 1 13.5 7 H17.5 Z" fill="${DARK}"/>`,

  // ── Simulate › Study ───────────────────────────────────────────────────
  'sim.study.static': wall() + banded('sim.study.static') + load() + tx(19, 22.5, 'σ', DARK, 8),
  'sim.part': beam() + face(quad([0, 3.5, 7.5], [12, 0, 0], [0, 5, 0]), 'none', A, 1.6, dash),
  'sim.study.frequency': wall() + beam() + pa('M10 3 C 11.5 0.5, 13 0.5, 14.5 3 S 17.5 5.5, 19 3 S 21.5 0.5, 23 3', A, 1.8),
  'sim.study.buckling': box([4, 4, 0], 4, 4, 1, GREY) + tube(curve((t) => [6 + 2.4 * Math.sin(t * Math.PI), 6, 1 + 10 * t], 14), BLUE, 3.2) + ar([6, 6, 16], [6, 6, 11.6], A, 1.8),
  'sim.study.thermal': banded('sim.study.thermal', ['#2563eb', '#a855f7', '#ef4444']) + pa('M19 13 V4.5 A1.8 1.8 0 0 1 22.6 4.5 V13', R, 1.4) + ci(20.8, 15, 2.4, R, 1.4, R),
  'sim.study.fatigue': wall() + beam() + pa('M8 14 L9.2 12 L10.4 14 L11.6 12 L12.8 14', R, 1.6) + pa('M14 3.5 C 15 1, 16 1, 17 3.5 S 19 6, 20 3.5 S 22 1, 23 3.5', A, 1.6),
  'sim.study.drop': box([3, 3, 6], 6, 6, 4, BLUE) + ln(5, 4.5, 5, 1, DARK, 1.2) + ln(8.5, 4, 8.5, 0.5, DARK, 1.2) + ln(12, 4.5, 12, 1, DARK, 1.2) + pa('M2 21.5 H22', DARK, 1.6) + [5, 9, 13, 17, 21].map((x) => ln(x, 21.5, x - 2.4, 24, DARK, 1.1)).join(''),
  'sim.study.nonlinear': pa('M3 21 V3 M3 21 H21', DARK, 1.4) + pa('M3 21 L9 9 C 12 5, 16 4.5, 21 4.2', A, 2),
  'sim.study.assembly': wall() + box([0, 3.5, 4], 7, 5, 3.5, BLUE) + box([7, 3.5, 4], 5, 5, 3.5, AMBER) + load(),

  // ── Simulate › Set up ──────────────────────────────────────────────────
  'sim.support.fixed': wall() + beam() + face(quad([0, 3.5, 4], [0, 5, 0], [0, 0, 3.5]), A, AMBER.edge, 1.2),
  'sim.support.bolted': wall() + beam() + nut(2.2, 6, 7.5, 1.6, AMBER) + nut(5.4, 6, 7.5, 1.6, AMBER),
  'sim.support.pin': beam() + face(ring(9.5, 6, 7.5, 1.6), NAVY, BLUE.edge, 0.7) + cylinder('sim-support-pin-pin', 9.5, 6, 2, 1.2, 10, AMBER) + face(quad([0, 3.5, 4], [0, 5, 0], [0, 0, 3.5]), 'rgba(100,116,139,0.1)', '#64748b', 0.8, dash),
  'sim.support.slider': beam() + [2, 6, 10].map((x) => roller(x)).join('') + under(5, 15, 2.9),
  'sim.support.elastic': beam() + spring(6) + under(7.5, 13.5, 7.4),
  'sim.support.symmetry': box([4, 3.5, 4], 8, 5, 3.5, BLUE) + face(quad([4, 1, 1.5], [0, 10, 0], [0, 0, 9]), 'rgba(217,119,6,0.12)', A, 1.1, dashdot) + load([10.5, 6, 7.5]),
  'sim.support.displacement': wall() + beam() + ar([12.6, 6, 3], [12.6, 6, -2], A, 1.8) + ln(17.5, 21.5, 21.5, 21.5, DARK, 1.2),
  'sim.load.force': wall() + beam() + load(TIP, A, 7),
  'sim.load.bearing': beam() + face(ring(9.5, 6, 7.5, 1.8), NAVY, BLUE.edge, 0.7) + ar([9.5, 2.2, 9.5], [9.5, 4.4, 7.6], A, 1.5) + ar([11.5, 3, 9.5], [11, 4.6, 7.6], A, 1.5) + ar([7.5, 3, 9.5], [8, 4.6, 7.6], A, 1.5),
  'sim.load.pressure': wall() + beam() + [2.5, 5, 7.5, 10].map((x) => ar([x, 6, 12], [x, 6, 7.8], A, 1.3)).join(''),
  'sim.load.gravity': wall() + beam() + ar([6, 6, 6], [6, 6, -1.5], A, 2.2) + tx(19.5, 22, 'g', A, 8),
  'sim.load.torque': wall() + beam() + turn(12, 6, 5.8, 2.8, A, 0.6, 5.4, 1.8),
  'sim.load.remote': wall() + beam() + line3([[12, 6, 6], [16, 10, 12]], DARK, 1.1, dash) + dot3([16, 10, 12], A, 1.8) + ar([16, 10, 12], [16, 10, 7], A, 1.4),
  'sim.load.centrifugal': cylinder('sim-load-centrifugal-disc', 6, 6, 0, 5, 3, BLUE) + turn(6, 6, 4.6, 2.4, DARK, 0.4, 4.8, 1.2) + ar([6, 6, 3], [6, -2.5, 3], A, 1.5) + ar([6, 6, 3], [14.5, 6, 3], A, 1.5),
  'sim.load.thermal': wall() + beam() + pa('M13 3 C 12 5, 14 6, 13 8 M16 2 C 15 4, 17 5, 16 7 M19 3 C 18 5, 20 6, 19 8', R, 1.5),
  'sim.material': beam(GREY) + box([7, 3.5, 7.5], 5, 5, 0.01, GREY) + `<rect x="14" y="2" width="8" height="8" rx="1.2" fill="${A}" stroke="${AMBER.edge}" stroke-width="0.9"/>` + ln(15.5, 4.5, 20.5, 4.5, '#fff', 1.1) + ln(15.5, 7, 19, 7, '#fff', 1.1),
  'sim.contact.bonded': box([0, 3.5, 4], 6, 5, 3.5, BLUE) + box([6, 3.5, 4], 6, 5, 3.5, AMBER) + face(quad([6, 3.5, 4], [0, 5, 0], [0, 0, 3.5]), 'none', A, 2.2),
  'sim.contact.touching': box([0, 3.5, 4], 5.4, 5, 3.5, BLUE) + box([6.6, 3.5, 4], 5.4, 5, 3.5, AMBER) + ar([3, 6, 9.5], [5.4, 6, 7], DARK, 1.2) + ar([9.5, 6, 9.5], [6.8, 6, 7], DARK, 1.2),

  // ── Simulate › Mesh ────────────────────────────────────────────────────
  'sim.mesh.settings': beam(GREY) + meshed(BLUE.edge) + ln(13, 4, 22, 4, DARK, 1.3) + ci(17.5, 4, 1.8, A, 1.3, A),
  'sim.mesh.make': beam(GREY) + meshed(A, 12, 0.75),
  'sim.mesh.local': beam(GREY) + meshed(BLUE.edge, 8) + face(quad([8, 3.5, 4], [4, 0, 0], [0, 0, 3.5]), 'rgba(217,119,6,0.3)', A, 1.2),
  'sim.mesh.refine': beam(GREY) + meshed(BLUE.edge, 4) + ci(14.6, 13.8, 3.2, A, 1.4) + ci(14.6, 13.8, 0.9, A, 1.4, A),
  'sim.mesh.quality': pa('M5 20 L12 4 L19 20 Z', BLUE.edge, 1.4, BLUE.top) + pa('M12 4 L13.6 20', BLUE.edge, 0.9) + tick,

  // ── Simulate › Run ─────────────────────────────────────────────────────
  'sim.goal': wall() + beam() + `<path d="M15.5 1.5 L22 3.6 V8.2 C 22 11.6, 19.2 13.4, 15.5 14.6 C 11.8 13.4, 9 11.6, 9 8.2 V3.6 Z" fill="${G}" stroke="#fff" stroke-width="0.9"/>` + tx(15.5, 10.4, '≥', '#fff', 7.5),
  'sim.accuracy': pa('M3 21 V3 M3 21 H21', DARK, 1.4) + pa('M4 6 L8 15 L12 11 L16 13 L20 12.4', A, 1.8) + ln(4, 12.4, 21, 12.4, G, 1.2, dash),
  'sim.run': banded('sim.run') + play,

  // ── Simulate › Results ─────────────────────────────────────────────────
  'sim.result.stress': wall() + banded('sim.result.stress', ['#ef4444', '#eab308', '#22c55e', '#06b6d4', '#2563eb']),
  'sim.result.displacement': wall() + banded('sim.result.displacement', ['#2563eb', '#06b6d4', '#22c55e', '#eab308', '#ef4444'], 3.2),
  'sim.result.deformed': wall() + box(BEAM.o, BEAM.a, BEAM.b, BEAM.c, { top: 'none', front: 'none', right: 'none', edge: '#64748b' }, dash) + banded('sim.result.deformed', [AMBER.top, AMBER.front, AMBER.right], 4),
  'sim.result.safety-factor': wall() + banded('sim.result.safety-factor', ['#dc2626', '#f59e0b', '#16a34a', '#16a34a', '#16a34a']) + tx(18.5, 6.5, 'FS', DARK, 6.5),
  'sim.result.strain': banded('sim.result.strain', ['#2563eb', '#22c55e', '#eab308']) + ar([0, 6, 5.8], [-3.5, 6, 5.8], A, 1.5) + ar([12, 6, 5.8], [15.5, 6, 5.8], A, 1.5),
  'sim.result.probe': wall() + banded('sim.result.probe') + pa('M15.5 11 V5', DARK, 1.2) + `<rect x="12" y="1" width="10" height="5" rx="1" fill="#fff" stroke="${DARK}" stroke-width="1.1"/>` + ln(13.8, 3.5, 20.2, 3.5, DARK, 1.2),
  'sim.result.animate': wall() + banded('sim.result.animate', undefined, 2.4) + play,
  'sim.assumptions': page(ci(12, 9, 2.6, A, 1.4) + ln(12, 13.5, 12, 19, A, 2)),
  'sim.report': page(pa('M7 18 V14 M10 18 V10 M13 18 V12 M16 18 V8', A, 2)),
  'sim.export': page(pa('M7 9 H15 M7 12 H13', DARK, 1.2)) + pa('M17 12 V21 M14 18 L17 21.2 L20 18', A, 2),
  'sim.compare': flatBars(2.5, 4, ['#2563eb', '#22c55e', '#eab308', '#ef4444']) + flatBars(2.5, 14, ['#2563eb', '#06b6d4', '#22c55e', '#eab308']) + tx(12, 13, '⇅', DARK, 8),
  'sim.change-setup': wall() + beam() + load() + pencil,

  // ── DFM › Process ──────────────────────────────────────────────────────
  'dfm.process.cnc-milling': part() + face(quad([3, 3, 6], [6, 0, 0], [0, 6, 0]), NAVY, BLUE.edge) + endMill('dfm.process.cnc-milling', 6, 6, 6.5, GREY),
  'dfm.process.cnc-turning': lathePart('dfm.process.cnc-turning') + pa('M7 15.5 L10 22 H4 Z', DARK, 1, GREY.right) + pa('M2 5 C 4 3, 7 3, 9 5', A, 1.6) + `<path d="M9.8 6.4 L8.2 4.4 L10.4 4.2 Z" fill="${A}"/>`,
  'dfm.process.cnc-5axis': part() + `<g transform="rotate(-24 14 6)">${endMill('dfm.process.cnc-5axis', 7, 7, 7, GREY)}</g>` + pa('M2 4 A10 10 0 0 1 8 1', A, 1.6),
  'dfm.process.edm': part() + ln(15, 0.5, 10, 23.5, A, 1.2) + pa('M12.6 9 L10.8 12 L12.8 12 L11 15.2', A, 1.4),
  'dfm.process.sheet-metal': sheetL(),
  'dfm.process.casting': part(GREY) + face(ring(6, 6, 6, 2.2), A, AMBER.edge) + pa('M14 2.5 L21.5 2.5 L20 7 L15.5 7 Z', DARK, 1.2, GREY.right) + pa('M14.5 5 C 12 6, 11 8, 11 10.5', A, 2.2),
  'dfm.process.injection': box([0, 0, 0], 12, 12, 4, GREY) + box([0, 0, 6], 12, 12, 4, GREY) + face(quad([3, 3, 4], [6, 0, 0], [0, 6, 0]), A, AMBER.edge) + line3([[6, 6, 10], [6, 6, 14]], DARK, 2.2),
  'dfm.process.forging': part() + box([2, 2, 10], 8, 8, 3, GREY) + line3([[6, 6, 13], [6, 6, 17]], DARK, 1.8) + ar([10.5, 10.5, 13], [10.5, 10.5, 7], A, 1.4),
  'dfm.process.extrusion': box([0, 0, 0], 1.5, 12, 12, GREY) + face(quad([1.5, 3, 3], [0, 6, 0], [0, 0, 2]), BLUE.right, BLUE.edge) + box([1.5, 3, 3], 10.5, 6, 2, BLUE) + box([1.5, 3, 5], 10.5, 2, 4, BLUE) + ar([13, 6, 9], [18, 6, 9], A, 1.8),
  'dfm.process.laser': box([0, 0, 0], 12, 12, 1.2, BLUE) + line3([[2, 6, 1.2], [9, 6, 1.2]], R, 1.6) + line3([[9, 6, 1.2], [9, 6, 13]], R, 1.6) + nozzle(15.5, 3),
  'dfm.process.welding': box([0, 0, 0], 6, 12, 2, BLUE) + box([6, 0, 0], 6, 12, 2, BLUE) + line3([[6, 0, 2], [6, 12, 2]], A, 2.6) + pa('M15 1.5 L11 9', DARK, 2.2) + `<path d="M10.2 9.8 L8.6 11.6 M10.2 9.8 L8 9.8 M10.2 9.8 L10.6 12" stroke="${A}" stroke-width="1.1" stroke-linecap="round"/>`,
  'dfm.process.fdm': layers() + nozzle(15, 3),
  'dfm.process.sla': `<path d="M2 12 V21 H22 V12" fill="rgba(217,119,6,0.18)" stroke="${DARK}" stroke-width="1.4"/>` + box([2, 2, 4], 8, 8, 4, BLUE) + ln(17, 2, 17, 13, R, 1.4),
  'dfm.process.sls': `<rect x="2" y="13" width="20" height="9" fill="rgba(148,163,184,0.3)" stroke="${DARK}" stroke-width="1.2"/>` + [4, 7, 10, 13, 16, 19].map((x) => `<circle cx="${x}" cy="17.5" r="0.7" fill="${DARK}"/>`).join('') + box([2, 2, 8], 8, 8, 2, BLUE) + ln(17, 2, 13, 13, R, 1.4),
  'dfm.process.metal-am': `<rect x="2" y="13" width="20" height="9" fill="rgba(148,163,184,0.3)" stroke="${DARK}" stroke-width="1.2"/>` + layers(4, GREY) + ln(18, 1.5, 16, 13, R, 1.4),
  'dfm.part': part() + `<rect x="1" y="1" width="22" height="22" rx="2.5" fill="none" stroke="${A}" stroke-width="1.4" ${dash}/>`,
  'dfm.thresholds': ln(3, 6, 21, 6, DARK, 1.4) + ci(9, 6, 2.2, A, 1.4, A) + ln(3, 12, 21, 12, DARK, 1.4) + ci(16, 12, 2.2, A, 1.4, A) + ln(3, 18, 21, 18, DARK, 1.4) + ci(6, 18, 2.2, A, 1.4, A),
  'dfm.run': part() + face(quad([0, 0, 6], [6, 0, 0], [0, 6, 0]), RED.top, RED.edge) + play,

  // ── DFM › Checks ───────────────────────────────────────────────────────
  'dfm.check.draft': drafted(RED) + pa('M7.4 19.8 L5.6 13', DARK, 1, 'none', dash) + pull([6, 6, 10]),
  'dfm.check.undercut': part() + face([[12, 0, 1.5], [12, 8, 1.5], [12, 8, 4.5], [12, 0, 4.5]], RED.front, RED.edge) + face([[9.5, 0, 4.5], [12, 0, 4.5], [12, 8, 4.5], [9.5, 8, 4.5]], RED.top, RED.edge, 0.6) + pull([6, 6, 7]),
  'dfm.check.side-action': part() + face(curve((t) => [6 + 1.8 * Math.cos(t * Math.PI * 2), 0, 3 + 1.8 * Math.sin(t * Math.PI * 2)], 20), RED.right, RED.edge) + ar([6, -1, 3], [6, -6, 3], DARK, 1.4) + pull([6, 6, 7]),
  'dfm.check.trapped-core': part(GREY) + face(curve((t) => [6 + 3 * Math.cos(t * Math.PI * 2), 0, 3 + 1.8 * Math.sin(t * Math.PI * 2)], 20), 'rgba(220,38,38,0.25)', RED.edge, 1.4, dash) + face(ring(6, 6, 6, 2), RED.front, RED.edge),
  'dfm.check.rib': box([0, 0, 0], 12, 12, 2, BLUE) + box([5.6, 0, 2], 0.8, 12, 7, RED),
  'dfm.check.boss': box([0, 0, 0], 12, 12, 2, BLUE) + cylinder('dfm-check-boss-boss', 6, 6, 2, 2.6, 6, RED) + face(ring(6, 6, 8, 1.2), NAVY, RED.edge, 0.6),
  'dfm.check.wall': box([0, 0, 0], 12, 12, 7, BLUE) + face(quad([2, 0.6, 7], [9.4, 0, 0], [0, 9.4, 0]), NAVY, BLUE.edge) + face(quad([0, 0, 7], [12, 0, 0], [0, 0.6, 0]), RED.top, RED.edge, 0.8) + face(quad([0, 0, 0], [12, 0, 0], [0, 0, 7]), RED.front, RED.edge, 0.6, 'fill-opacity="0.55"'),
  'dfm.check.sharp-corner': box([0, 0, 0], 12, 12, 3, BLUE) + box([0, 8, 3], 12, 4, 7, BLUE) + line3([[0, 8, 3], [12, 8, 3]], R, 2.4) + dot3([6, 8, 3], R, 1.6),
  'dfm.check.corner-radius': part() + face(quad([2, 2, 6], [8, 0, 0], [0, 8, 0]), NAVY, BLUE.edge) + line3(ring(8, 8, 6, 2, 0, Math.PI / 2, 8), R, 2.2) + endMill('dfm.check.corner-radius', 8, 8, 7, GREY, 1.4, 5),
  'dfm.check.hole-depth': box([0, 0, 0], 12, 12, 10, BLUE) + face(ring(6, 6, 10, 1.4), NAVY, R, 1.6) + line3([[6, 6, 10], [6, 6, 0.5]], R, 1.4, dash) + both([12.6, 0, 0.5], [12.6, 0, 10], DARK, 1.1),
  'dfm.check.hole-size': part() + face(ring(6, 6, 6, 0.7), NAVY, R, 1.2) + ci(P([6, 6, 6])[0], P([6, 6, 6])[1], 3.6, R, 1.3),
  'dfm.check.drill-size': part() + face(ring(6, 6, 6, 2), NAVY, A, 1.4) + cylinder('dfm-check-drill-size-bit', 6, 6, 7.5, 1.6, 6, GREY) + line3(curve((t) => [6 + 1.6 * Math.cos(t * 12), 6 + 1.6 * Math.sin(t * 12), 7.5 + 6 * t], 24), GREY.edge, 0.6),
  'dfm.check.tool-access': part() + face(curve((t) => [12, 6 + 1.6 * Math.cos(t * Math.PI * 2), 3 + 1.6 * Math.sin(t * Math.PI * 2)], 20), RED.right, RED.edge, 1.2) + endMill('dfm.check.tool-access', 6, 6, 7, GREY) + line3([[8.5, 3.5, 12], [12, 6, 4.6]], R, 1.3, dash),
  'dfm.check.blind-floor': box([0, 0, 0], 12, 12, 7, BLUE) + face([[4, 0, 7], [8, 0, 7], [8, 0, 2.5], [6, 0, 1], [4, 0, 2.5]], NAVY, BLUE.edge) + line3([[4, 0, 2.5], [6, 0, 1], [8, 0, 2.5]], R, 2),
  'dfm.check.thread': box([0, 0, 0], 12, 12, 8, BLUE) + face(ring(6, 6, 8, 2), NAVY, BLUE.edge) + line3(curve((t) => [6 + 2 * Math.cos(t * 20), 6 + 2 * Math.sin(t * 20), 8 - 6 * t], 50), R, 0.9),
  'dfm.check.turnable': lathePart('dfm.check.turnable') + `<rect x="8" y="8.5" width="5" height="2.4" fill="${R}" stroke="${RED.edge}" stroke-width="0.7"/>` + ln(1, 12, 22.5, 12, DARK, 0.9, dashdot),
  'dfm.check.overhang': box([3, 3, 0], 6, 6, 7, BLUE) + box([3, 3, 7], 6, 6, 3, BLUE) + box([9, 3, 7], 4, 6, 3, RED) + ar([11, 6, 6], [11, 6, 1], DARK, 1.2),
  'dfm.check.trapped-volume': part(GREY) + face(curve((t) => [6 + 3 * Math.cos(t * Math.PI * 2), 0, 3 + 2 * Math.sin(t * Math.PI * 2)], 20), RED.front, RED.edge, 0.9) + pa('M13 22 L13.2 20.5 M16 23 L16.4 21', R, 1, 'none'),
  'dfm.check.bend-radius': sheetL(RED),
  'dfm.check.hole-edge': box([0, 0, 0], 12, 12, 1.6, BLUE) + face(ring(9.2, 2.6, 1.6, 2), NAVY, R, 1.6) + both([12, 2.6, 2], [11.2, 2.6, 2], R, 1.2) + line3([[12, 0, 1.6], [12, 12, 1.6]], R, 1.8),
  'dfm.check.flange': sheetL(BLUE, RED, 3.4),
  'dfm.check.unfold': surfaceSheet(),

  // ── DFM › Review ───────────────────────────────────────────────────────
  'dfm.show-all': part() + face(quad([0, 0, 6], [6, 0, 0], [0, 6, 0]), RED.top, RED.edge) + face(quad([6, 6, 6], [6, 0, 0], [0, 6, 0]), AMBER.top, AMBER.edge) + face(quad([0, 0, 0], [5, 0, 0], [0, 0, 6]), GREEN.front, GREEN.edge),
  'dfm.why': part() + face(quad([0, 0, 6], [6, 0, 0], [0, 6, 0]), RED.top, RED.edge) + `<rect x="13" y="1.5" width="9.5" height="7" rx="1" fill="#334155" stroke="#94a3b8" stroke-width="0.7"/><path d="M13 3.6 L22.5 3.6" stroke="#fff" stroke-width="0.9"/><path d="M14.5 1.5 L16 3.6 M17.5 1.5 L19 3.6 M20.5 1.5 L22 3.6" stroke="#fff" stroke-width="0.9"/><path d="M16.6 4.6 L19.6 6.2 L16.6 7.8 Z" fill="#fff"/>`,
  'dfm.report': page(pa('M7 9 L8.5 10.5 L11 8 M7 14 L8.5 15.5 L11 13', G, 1.4) + ln(12.5, 9.5, 16.5, 9.5, DARK, 1.1) + ln(12.5, 14.5, 16.5, 14.5, DARK, 1.1) + pa('M7.5 18 L10.5 21 M10.5 18 L7.5 21', R, 1.3) + ln(12.5, 19.5, 16.5, 19.5, DARK, 1.1)),
  'dfm.cost': part() + `<circle cx="17.5" cy="7" r="5" fill="${A}" stroke="${AMBER.edge}" stroke-width="1"/>` + tx(17.5, 9.8, '₹', '#fff', 8),
  'dfm.compare': box([0, 0, 0], 5, 12, 6, BLUE) + box([7, 0, 0], 5, 12, 6, BLUE) + face(quad([7, 0, 6], [5, 0, 0], [0, 4, 0]), RED.top, RED.edge) + tx(20, 7, '⇄', DARK, 8),
} satisfies Record<string, string>

/** A doubly curved sheet (cannot be unfolded flat), red. */
function surfaceSheet(): string {
  const z = (x: number, y: number) => 2 + 0.06 * ((x - 6) ** 2 + (y - 6) ** 2)
  const n = 12
  const edge = (fn: (t: number) => [number, number]) =>
    curve((t) => {
      const [x, y] = fn(t)
      return [x, y, z(x, y)]
    }, n)
  const front = edge((t) => [0.5 + 11 * t, 0.5])
  const right = edge((t) => [11.5, 0.5 + 11 * t])
  const back = edge((t) => [11.5 - 11 * t, 11.5])
  const left = edge((t) => [0.5, 11.5 - 11 * t])
  return face([...front, ...right, ...back, ...left], RED.top, RED.edge, 0.9) + line3(edge((t) => [0.5 + 11 * t, 6]), RED.edge, 0.6) + line3(edge((t) => [6, 0.5 + 11 * t]), RED.edge, 0.6)
}
