/**
 * The Drawing workspace's tool icons (Varun 2026-12-15: "even in drawing ...
 * there are no annotate tools, no measuring tools ... this definitely can
 * improve"). One flat kit, read the way a drawing reads:
 *
 *  - the sheet, frames, tables and lettering in the text colour
 *    (`currentColor`), so they show on light and dark;
 *  - the part as drawn (a view's line work) in blue;
 *  - what the tool adds -- the dimension, the symbol, the new view -- in
 *    amber; what it removes in red; a measurement (temporary, never inked)
 *    dashed.
 *
 * Keyed by command id; merged into `./tool-glyphs` TOOL_GLYPHS, so the
 * ribbon, the palette and the review sheet draw the very same pictures.
 * Each is the inner markup of a 24 x 24 SVG; none uses an id.
 */

const K = 'currentColor'
const B = '#2f8fe0'
const BF = 'rgba(47,143,224,0.14)'
const A = '#f29d0b'
const AF = 'rgba(217,119,6,0.22)'
const R = '#e8472e'
const G = '#20a35a'
const PAPER = 'rgba(148,163,184,0.12)'

const f = (n: number) => String(Math.round(n * 100) / 100)
const ln = (x1: number, y1: number, x2: number, y2: number, c = B, w = 1.8, extra = '') =>
  `<line x1="${f(x1)}" y1="${f(y1)}" x2="${f(x2)}" y2="${f(y2)}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" ${extra}/>`
const pa = (d: string, c = B, w = 1.8, fill = 'none', extra = '') =>
  `<path d="${d}" fill="${fill}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
const rc = (x: number, y: number, w: number, h: number, c = B, sw = 1.8, fill = BF, extra = '') =>
  `<rect x="${f(x)}" y="${f(y)}" width="${f(w)}" height="${f(h)}" rx="0.4" fill="${fill}" stroke="${c}" stroke-width="${sw}" stroke-linejoin="round" ${extra}/>`
const ci = (x: number, y: number, r: number, c = B, w = 1.8, fill = 'none', extra = '') =>
  `<circle cx="${f(x)}" cy="${f(y)}" r="${f(r)}" fill="${fill}" stroke="${c}" stroke-width="${w}" ${extra}/>`
const dt = (x: number, y: number, c = K, r = 1.5) => `<circle cx="${f(x)}" cy="${f(y)}" r="${r}" fill="${c}"/>`
const tx = (x: number, y: number, t: string, c = A, size = 7, weight = 800) =>
  `<text x="${f(x)}" y="${f(y)}" font-family="ui-sans-serif,system-ui,sans-serif" font-size="${size}" font-weight="${weight}" fill="${c}" text-anchor="middle">${t}</text>`
const dash = 'stroke-dasharray="2 1.6"'
const chain = 'stroke-dasharray="4 1.4 1 1.4"'

/** A filled arrowhead with its tip at (x, y), pointing along angle `a`. */
const head = (x: number, y: number, a: number, c = A, s = 2.6) => {
  const bx = x - s * Math.cos(a)
  const by = y - s * Math.sin(a)
  const px = (s / 2.4) * -Math.sin(a)
  const py = (s / 2.4) * Math.cos(a)
  return `<path d="M${f(x)} ${f(y)} L${f(bx + px)} ${f(by + py)} L${f(bx - px)} ${f(by - py)} Z" fill="${c}"/>`
}
/** A dimension line between two points, arrowheads at both ends. */
const dim = (x1: number, y1: number, x2: number, y2: number, c = A, w = 1.4) => {
  const a = Math.atan2(y2 - y1, x2 - x1)
  return ln(x1, y1, x2, y2, c, w) + head(x2, y2, a, c) + head(x1, y1, a + Math.PI, c)
}
/** A horizontal dimension over [x1, x2] at height y, its extension lines
 *  down to `from`. */
const dimH = (x1: number, x2: number, y: number, from: number, c = A) =>
  ln(x1, from, x1, y - 1.2, c, 1) + ln(x2, from, x2, y - 1.2, c, 1) + dim(x1, y, x2, y, c)
/** A measurement: a dashed line with its two picked points. */
const meas = (x1: number, y1: number, x2: number, y2: number) => ln(x1, y1, x2, y2, A, 1.6, dash) + dt(x1, y1, A, 1.7) + dt(x2, y2, A, 1.7)

/** The sheet: paper and frame. */
const sheet = (x = 2.5, y = 3.5, w = 19, h = 17) => rc(x, y, w, h, K, 1.3, PAPER)
/** The sheet with its title block, bottom right. */
const sheetTb = () => sheet() + pa('M13.5 20.5 V16.5 H21.5', K, 1, 'none') + ln(13.5, 18.5, 21.5, 18.5, K, 0.7)
/** A view drawn on the sheet: the part's outline. */
const view = (x: number, y: number, w: number, h: number, c = B, fill = BF, sw = 1.6) => rc(x, y, w, h, c, sw, fill)
/** A plate with a hole: the part as most icons draw it. */
const plate = (x = 3, y = 9, w = 18, h = 11) => rc(x, y, w, h, B, 1.8, BF)

const badge = (fill: string, mark: string) =>
  `<circle cx="18.6" cy="18.6" r="4.4" fill="${fill}" stroke="#fff" stroke-width="0.9"/>${mark}`
const plus = badge(A, `<path d="M18.6 16 V21.2 M16 18.6 H21.2" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`)
const cross = badge(R, `<path d="M16.8 16.8 L20.4 20.4 M20.4 16.8 L16.8 20.4" stroke="#fff" stroke-width="1.7" stroke-linecap="round"/>`)
const tick = badge(G, `<path d="M16.4 18.8 L18 20.4 L21 17" fill="none" stroke="#fff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>`)
const pencil = `<path d="M13.6 12.2 L20.6 5.2 L22.8 7.4 L15.8 14.4 Z" fill="${A}" stroke="#8a5500" stroke-width="0.8" stroke-linejoin="round"/><path d="M13.6 12.2 L12.6 15.4 L15.8 14.4 Z" fill="${K}"/>`
const bolt = `<path d="M19.5 1.5 L16.8 7 H19.6 L17.2 12.5 L23 5.5 H20 L22.5 1.5 Z" fill="${A}"/>`
const turn = (cx: number, cy: number, r: number, c = A) =>
  pa(`M${f(cx + r)} ${f(cy)} A${r} ${r} 0 1 1 ${f(cx)} ${f(cy - r)}`, c, 1.7) + head(cx + 0.3, cy - r, 0, c, 2.6)

/** A view among the standard arrangement (third angle): FRONT, with TOP
 *  above, BOTTOM below, LEFT and RIGHT either side. The one being added is
 *  amber; the others are the views already there. */
const SLOTS = {
  front: [8.5, 10, 7, 5],
  top: [8.5, 5, 7, 3.6],
  bottom: [8.5, 16.4, 7, 2.9],
  left: [3.8, 10, 3.4, 5],
  right: [16.8, 10, 3.4, 5],
} as const
const arrangement = (add: keyof typeof SLOTS) =>
  sheet() +
  (Object.keys(SLOTS) as (keyof typeof SLOTS)[])
    .map((k) => {
      const [x, y, w, h] = SLOTS[k]
      if (k === add) return view(x, y, w, h, A, AF, 1.8)
      if (k === 'front') return view(x, y, w, h, B, BF, 1.3)
      return ''
    })
    .join('')

/** A small table: rows and columns on the sheet. */
const table = (x: number, y: number, cols: readonly number[], rows: number, rh = 2.6, c = K) => {
  const w = cols.reduce((s, n) => s + n, 0)
  let out = rc(x, y, w, rows * rh, c, 1.1, 'none')
  for (let r = 1; r < rows; r++) out += ln(x, y + r * rh, x + w, y + r * rh, c, 0.7)
  let cx = x
  for (const cw of cols.slice(0, -1)) {
    cx += cw
    out += ln(cx, y, cx, y + rows * rh, c, 0.7)
  }
  return out
}
/** The header row of a table, filled amber. */
const header = (x: number, y: number, w: number, rh = 2.6) => rc(x, y, w, rh, A, 1.1, AF)

/** The ISO 128 projection symbol: a truncated cone seen from the side and
 *  from its end. First angle puts the end view to the RIGHT of the side
 *  view; third angle to the LEFT. */
const projSymbol = (first: boolean) => {
  const side = (x: number) => pa(`M${x} 9 L${x + 8} 6.5 L${x + 8} 17.5 L${x} 15 Z`, B, 1.6, BF)
  const end = (x: number) => ci(x, 12, 5.5, A, 1.7, AF) + ci(x, 12, 3, A, 1.4) + ln(x - 7, 12, x + 7, 12, K, 0.7, chain)
  return first ? side(2) + end(17) : end(7) + side(14)
}

const EXPORT_LABEL = (t: string) =>
  sheet(3, 2.5, 13, 16) + view(5, 5, 9, 5, B, BF, 1.3) + tx(9.5, 15.8, t, A, 5.4) + pa('M19.5 9 V20 M16.6 17.2 L19.5 20.2 L22.4 17.2', A, 2)

export const DRAWING_GLYPHS = {
  // ── Layout › Views ──────────────────────────────────────────────────────
  'drawing.view.base': sheet() + view(5, 8, 10, 7) + ci(10, 11.5, 2, B, 1.3) + plus,
  'drawing.view.front': arrangement('front'),
  'drawing.view.top': arrangement('top'),
  'drawing.view.right': arrangement('right'),
  'drawing.view.left': arrangement('left'),
  'drawing.view.bottom': arrangement('bottom'),
  'drawing.view.isometric':
    sheet() +
    pa('M12 6 L18 9.2 V15.6 L12 18.8 L6 15.6 V9.2 Z', A, 1.6, AF) +
    pa('M6 9.2 L12 12.4 L18 9.2 M12 12.4 V18.8', A, 1.3),
  'drawing.view.section':
    plate(3, 6, 18, 12) +
    [7, 10.5, 14, 17.5].map((x) => ln(x - 3, 17.5, x + 1.5, 6.5, A, 1, '')).join('') +
    pa('M3 6 H21 V18 H3 Z', B, 1.8, 'none') +
    ln(1.5, 3.5, 22.5, 3.5, K, 1.2, chain) +
    head(3, 6.2, Math.PI / 2, K, 2.4) +
    head(21, 6.2, Math.PI / 2, K, 2.4),
  'drawing.view.detail':
    view(2.5, 9, 10, 10) + ci(11, 10.5, 3.2, A, 1.5, 'none', dash) + ci(17, 8, 5.5, A, 1.7, AF) + pa('M11.5 8 H22.5 M17 2.5 V8', B, 1.6) + tx(5, 6.5, 'A', A, 6),
  'drawing.view.auxiliary':
    view(3, 12, 8, 8) + pa('M11 12 L16 7', K, 1, 'none', dash) + `<g transform="rotate(-45 17.5 8.5)">${view(14, 6, 7, 5, A, AF, 1.8)}</g>`,
  'drawing.view.break':
    pa('M2.5 8 H9.5 M14.5 8 H21.5 M2.5 16 H9.5 M14.5 16 H21.5 M2.5 8 V16 M21.5 8 V16', B, 1.8) +
    pa('M9.5 6.5 C 11 9, 8 11, 9.5 12 C 11 13, 8 15, 9.5 17.5', A, 1.5) +
    pa('M14.5 6.5 C 16 9, 13 11, 14.5 12 C 16 13, 13 15, 14.5 17.5', A, 1.5),
  'drawing.view.broken-out':
    plate(3, 5, 18, 14) +
    pa('M11 8 C 15 6.5, 19 8.5, 18.5 12 C 18 15.5, 13 17, 10.5 14.5 C 8.5 12.5, 8.5 9, 11 8 Z', A, 1.4, AF) +
    ln(11.5, 15, 16.5, 8.5, A, 0.9) +
    ln(13.5, 16, 18, 10.5, A, 0.9),
  'drawing.view.crop': plate(2.5, 4, 19, 16) + ci(10, 12, 3, B, 1.4) + rc(5.5, 7, 9.5, 10, A, 1.6, 'none', dash) + pa('M5.5 4 V2 M3.5 7 H1.5', K, 1),
  'drawing.view.draft': sheet() + pa('M5 15 L10 9 L14 13 L18 7', A, 1.7) + pencil,
  'drawing.view.flat-pattern': pa('M8.5 3 H15.5 V8.5 H21 V15.5 H15.5 V21 H8.5 V15.5 H3 V8.5 H8.5 Z', B, 1.6, BF) + pa('M8.5 8.5 H15.5 V15.5 H8.5 Z', A, 1.1, 'none', dash),

  // ── Layout › Arrange ────────────────────────────────────────────────────
  'drawing.view.align': view(3, 4, 7, 6) + view(14, 14, 7, 6) + ln(6.5, 12, 6.5, 22, A, 1.4, dash) + pa('M17.5 12.5 L17.5 12.5', A) + ln(17.5, 2, 17.5, 12, A, 1.4, dash) + head(6.5, 22, Math.PI / 2, A) + pa('M10 17 H13', A, 1.4) + head(13.6, 17, 0, A),
  'drawing.view.rotate': view(6, 7, 12, 10) + turn(12, 12, 8.5),
  'drawing.view.move': view(4, 6, 9, 7, B, BF, 1.3) + view(11, 11, 9, 7, A, AF, 1.8) + pa('M8.5 9.5 L14.5 14.5', A, 1.6) + head(15.2, 15, Math.atan2(5, 6), A),
  'drawing.view.scale': view(3, 13, 6, 6, B, BF, 1.3) + view(9, 3, 12, 12, A, 'none', 1.8) + tx(15, 11.5, '2:1', A, 5.6),
  'drawing.view.hidden-lines': plate(3, 6, 18, 12) + ln(9, 6, 9, 18, A, 1.6, dash) + ln(15, 6, 15, 18, A, 1.6, dash),
  'drawing.view.delete': sheet() + view(5, 7, 10, 8) + cross,

  // ── Layout › Sheet ──────────────────────────────────────────────────────
  'drawing.sheet.size': sheet() + tx(12, 14.6, 'A3', A, 8),
  'drawing.sheet.first-angle': projSymbol(true),
  'drawing.sheet.third-angle': projSymbol(false),
  'drawing.sheet.title-block':
    sheet() + rc(11.5, 13.5, 10, 7, A, 1.4, AF) + ln(11.5, 16, 21.5, 16, A, 0.9) + ln(11.5, 18.3, 21.5, 18.3, A, 0.9) + ln(15.5, 16, 15.5, 20.5, A, 0.9),
  'drawing.sheet.add': sheet(2.5, 2.5, 14, 15) + sheet(6, 5.5, 14, 15) + plus,
  'drawing.sheet.move-to': sheet(1.5, 4, 10, 13) + view(3.5, 7, 6, 4, B, BF, 1.2) + sheet(13, 7, 9, 13) + pa('M9.5 9 C 12 4, 16 4, 17.5 10.5', A, 1.6) + head(17.6, 11.4, Math.PI / 2, A),
  'drawing.sheet.copy-to': sheet(1.5, 4, 10, 13) + view(3.5, 7, 6, 4, B, BF, 1.2) + sheet(13, 7, 9, 13) + view(15, 10, 5.5, 4, A, AF, 1.4) + pa('M9.5 9 C 12 4, 15 5, 16 8.6', A, 1.3, 'none', dash),
  'drawing.sheet.border':
    sheet(1.5, 2.5, 21, 19) + rc(4, 5, 16, 14, A, 1.3, 'none') + [8, 12, 16].map((x) => ln(x, 2.5, x, 5, A, 1)).join('') + [9.7, 14.3].map((y) => ln(1.5, y, 4, y, A, 1)).join(''),
  'drawing.sheet.standard': sheet() + tx(12, 11.5, 'ISO', A, 6.6) + tx(12, 18, 'ASME', K, 4.8, 700),
  'drawing.sheet.image': sheet() + pa('M4.5 18 L9.5 11 L12.5 15 L15 12.5 L19.5 18 Z', A, 1.3, AF) + ci(16.5, 8, 1.7, A, 1.3, AF),
  'drawing.sheet.sketch': sheet() + ci(9, 12, 3.6, A, 1.6) + ln(4.5, 17.5, 15, 17.5, A, 1.6) + pencil,
  'drawing.sheet.hatch': rc(3.5, 3.5, 17, 17, B, 1.8, BF) + [7, 11.5, 16, 20.5, 25, 29.5].map((s) => ln(Math.max(3.5, s - 17), Math.min(20.5, s), Math.min(20.5, s), Math.max(3.5, s - 17), A, 1)).join(''),

  // ── Annotate › Dimension ────────────────────────────────────────────────
  'drawing.dimension.add': plate(3, 11, 18, 9) + dimH(3, 21, 6.5, 10) + tx(12, 5.3, '40', A, 6),
  'drawing.dimension.round': ci(10, 13, 6.5, B, 1.8, BF) + ci(10, 13, 0.2, B, 0.6) + dim(5.4, 17.6, 14.6, 8.4) + pa('M14.6 8.4 L17 6 H22', A, 1.3) + tx(19, 5, 'Ø', A, 6.6),
  'drawing.dimension.angle': ln(3, 20, 21, 20) + ln(3, 20, 17, 6) + pa('M13 20 A10 10 0 0 0 10.1 12.9', A, 1.5) + head(13, 19.8, Math.PI / 2, A, 2.3) + head(10.1, 12.9, -Math.PI / 4 - Math.PI / 2, A, 2.3) + tx(17, 15.5, '30°', A, 5.6),
  'drawing.dimension.hole': ci(8, 15, 5, B, 1.8, BF) + ln(8, 9, 8, 21, K, 0.7, chain) + ln(2, 15, 14, 15, K, 0.7, chain) + pa('M11.5 11.5 L16 6.5 H22.5', A, 1.3) + head(11.5, 11.5, Math.PI * 0.75, A) + tx(19, 5, 'Ø6', A, 5.4),
  'drawing.dimension.chamfer': pa('M3 21 V9 L9 3 H21', B, 1.8) + pa('M3 9 L9 3', A, 2) + pa('M6 6 L12 12 H21', A, 1.3) + head(6, 6, Math.PI * 1.25, A) + tx(16.5, 10.8, '1×45°', A, 4.6),
  'drawing.dimension.pattern': [[6, 7], [14, 7], [6, 15], [14, 15]].map(([x, y]) => ci(x, y, 2.2, B, 1.5, BF)).join('') + pa('M15.7 16.6 L19 20 H23', A, 1.2) + tx(17.5, 7.3, '4×', A, 6.4),
  'drawing.dimension.pcd': ci(12, 12, 7.5, A, 1.4, 'none', chain) + [[12, 4.5], [19.5, 12], [12, 19.5], [4.5, 12]].map(([x, y]) => ci(x, y, 2, B, 1.5, BF)).join('') + dt(12, 12, A, 1.3),
  'drawing.dimension.thread': rc(4, 3, 8, 18, B, 1.8, BF) + [5, 8, 11, 14, 17].map((y) => ln(4, y, 12, y + 2, B, 1)).join('') + pa('M12 10 L16 5.8 H22.5', A, 1.3) + head(12, 10, Math.PI * 0.75, A) + tx(19.2, 4.6, 'M8', A, 5.4),
  'drawing.dimension.arc-length': pa('M3 20 A11 11 0 0 1 21 20', B, 1.8) + pa('M5.5 13.5 A8 8 0 0 1 18.5 13.5', A, 1.4) + head(5.5, 13.5, Math.PI * 0.72, A, 2.2) + head(18.5, 13.5, Math.PI * 0.28, A, 2.2) + pa('M9.5 7 A3 3 0 0 1 14.5 7', A, 1.2),
  'drawing.dimension.chain': pa('M2 21 V15 H8 V11 H14 V7 H22 V21 Z', B, 1.6, BF) + dim(2, 4, 8, 4) + dim(8, 4, 14, 4) + dim(14, 4, 22, 4),
  'drawing.dimension.baseline': pa('M2 21 V15 H8 V11 H14 V7 H22 V21 Z', B, 1.6, BF) + ln(2, 2, 2, 15, A, 1) + dim(2, 10, 8, 10) + dim(2, 6.5, 14, 6.5) + dim(2, 3, 22, 3),
  'drawing.dimension.ordinate': pa('M3 21 V8 H21 V21 Z', B, 1.6, BF) + [3, 12, 21].map((x) => ln(x, 8, x, 5, A, 1.2)).join('') + tx(3.4, 4, '0', A, 4.6) + tx(12, 4, '9', A, 4.6) + tx(20.2, 4, '18', A, 4.6),
  'drawing.dimension.restore': plate(3, 12, 18, 8) + dimH(3, 21, 7.5, 11) + turn(19, 6, 3.4, G),
  'drawing.dimension.count': ci(6, 15, 3.2, B, 1.5, BF) + ci(16, 15, 3.2, B, 1.5, BF) + tx(11, 8.6, '4× R5', A, 6.2),
  'drawing.dimension.restyle': dim(2, 6, 8, 6) + dim(8, 6, 14, 6) + pa('M12 9 V13', K, 1.2) + head(12, 13.8, Math.PI / 2, K, 2.2) + dim(2, 17, 14, 17) + dim(2, 21, 21, 21) + ln(2, 15, 2, 22.5, A, 0.9),
  'drawing.dimension.reattach': plate(3, 12, 18, 8) + ln(3, 11, 3, 6.5, A, 1) + pa('M15 11 V6.5', A, 1, 'none', dash) + ln(21, 11, 21, 6.5, A, 1) + dim(3, 7.5, 21, 7.5) + pa('M15 4 C 17 1.5, 20 1.5, 21 4.5', K, 1.2),
  'drawing.dimension.delete': plate(3, 12, 18, 8) + dimH(3, 21, 7.5, 11) + cross,
  'drawing.dimension.from-model':
    pa('M4 8 L10 5 L16 8 V14 L10 17 L4 14 Z', B, 1.5, BF) + pa('M4 8 L10 11 L16 8 M10 11 V17', B, 1.1) + dim(4, 20.5, 16, 20.5) + dim(19.5, 8, 19.5, 14) + bolt,
  'drawing.dimension.change-part': plate(3, 13, 18, 8) + dimH(3, 21, 8.5, 12) + tx(9, 7, '40', A, 5.6) + pencil,

  // ── Annotate › Edit ─────────────────────────────────────────────────────
  'drawing.annotate.tolerance': plate(3, 13, 18, 8) + dimH(3, 21, 9.5, 12) + tx(12, 7.6, '40 ±0.1', A, 5.4),
  'drawing.annotate.text': plate(3, 13, 18, 8) + dimH(3, 21, 9.5, 12) + tx(12, 7.6, '40 TYP', A, 5.4),
  'drawing.annotate.move': plate(3, 14, 18, 7) + ln(3, 13, 3, 8, A, 1, dash) + ln(21, 13, 21, 8, A, 1, dash) + dim(3, 8.5, 21, 8.5, A, 1.2) + pa('M12 1.5 V7 M9.5 4 L12 1.5 L14.5 4', A, 1.4),

  // ── Annotate › Notes ────────────────────────────────────────────────────
  'drawing.note': rc(2.5, 3.5, 14, 9, A, 1.4, AF) + ln(5, 6.6, 14, 6.6, A, 1.1) + ln(5, 9.4, 11.5, 9.4, A, 1.1) + ln(16.5, 8, 21.5, 19, A, 1.2) + dt(21.5, 19, A, 1.6),
  'drawing.leader': view(13, 13, 9, 8) + pa('M2.5 5.5 H8 L14.5 13.5', A, 1.4) + head(14.5, 13.5, Math.atan2(8, 6.5), A) + tx(5, 4.3, 'A', A, 5),
  'drawing.general-notes': sheet() + tx(6.5, 9, '1.', A, 5) + ln(9, 7.5, 18, 7.5, A, 1.2) + tx(6.5, 13, '2.', A, 5) + ln(9, 11.5, 16, 11.5, A, 1.2) + tx(6.5, 17, '3.', A, 5) + ln(9, 15.5, 17, 15.5, A, 1.2),
  'drawing.revision-cloud':
    pa('M5 10 A3 3 0 0 1 10 7 A3 3 0 0 1 15.5 7 A3 3 0 0 1 19.5 11 A3 3 0 0 1 18 16.5 A3 3 0 0 1 12 17.5 A3 3 0 0 1 6.5 16.5 A3 3 0 0 1 5 10 Z', A, 1.5, AF) +
    pa('M12 9.6 L14.6 14.2 H9.4 Z', K, 1.2) +
    tx(12, 13.6, 'B', K, 3.6),

  // ── Annotate › Symbols ──────────────────────────────────────────────────
  'drawing.symbol.centre-mark': ci(12, 12, 7, B, 1.8, BF) + ln(12, 2.5, 12, 21.5, A, 1.2, chain) + ln(2.5, 12, 21.5, 12, A, 1.2, chain) + ln(10.5, 12, 13.5, 12, A, 1.4) + ln(12, 10.5, 12, 13.5, A, 1.4),
  'drawing.symbol.centre-line': pa('M5 3 V21 M19 3 V21', B, 1.8) + ln(12, 1.5, 12, 22.5, A, 1.4, chain),
  'drawing.symbol.gdt': rc(1.5, 7.5, 21, 9, A, 1.4, AF) + ln(8, 7.5, 8, 16.5, A, 1) + ln(16.5, 7.5, 16.5, 16.5, A, 1) + ci(4.75, 12, 2.3, K, 1.1) + ln(4.75, 9, 4.75, 15, K, 0.9) + ln(1.9, 12, 7.6, 12, K, 0.9) + tx(12.2, 14, '0.1', K, 4.6, 700) + tx(19.5, 14, 'A', K, 5.2),
  'drawing.symbol.datum': ln(2, 21, 22, 21) + pa('M8.5 21 L12 16.5 L15.5 21 Z', A, 1.2, A) + ln(12, 16.5, 12, 12, A, 1.3) + rc(8, 4, 8, 8, A, 1.4, AF) + tx(12, 10.4, 'A', A, 6.4),
  'drawing.symbol.datum-target': ci(12, 9.5, 6.5, A, 1.4, AF) + ln(5.5, 9.5, 18.5, 9.5, A, 1) + tx(12, 8.4, '⌀4', A, 3.8) + tx(12, 14, 'A1', A, 4) + ln(12, 16, 12, 21, A, 1.2) + pa('M10 19 L14 23 M14 19 L10 23', A, 1.3),
  'drawing.symbol.surface': ln(2, 21, 22, 21) + pa('M5 15.5 L8 21 L14.5 6 H22', A, 1.6) + tx(17.8, 4.8, 'Ra', A, 4.4),
  'drawing.symbol.weld': ln(9, 20.5, 23, 20.5) + ln(16.5, 9.5, 16.5, 20.5) + ln(1.5, 11, 9.5, 11, A, 1.4) + pa('M9.5 11 L15.4 18.6', A, 1.4) + head(16, 19.4, Math.atan2(7.6, 5.9), A) + pa('M3.5 11 V15.5 L8 11 Z', A, 1.2, A),
  // ── Annotate › Tidy ─────────────────────────────────────────────────────
  'drawing.tidy.dimensions': dim(2.5, 5, 13, 5) + dim(2.5, 10, 17, 10) + dim(2.5, 15, 21, 15) + ln(2.5, 3, 2.5, 21, K, 0.9) + `<path d="M18.5 2 L19.3 4.2 L21.5 5 L19.3 5.8 L18.5 8 L17.7 5.8 L15.5 5 L17.7 4.2 Z" fill="${A}"/>`,
  'drawing.tidy.align': tx(6, 8, '12', A, 5.2) + tx(14, 8, '30', A, 5.2) + tx(20, 8, '8', A, 5.2) + ln(1.5, 9.4, 22.5, 9.4, A, 1.1, dash) + ln(3, 14, 21, 14, B, 1.6) + ln(3, 19, 21, 19, B, 1.6),
  'drawing.tidy.space': dim(3, 5, 21, 5) + dim(3, 10, 21, 10) + dim(3, 15, 21, 15) + pa('M22.5 5.8 V9.2 M22.5 10.8 V14.2', K, 0.9) + ln(1.5, 7.5, 1.5, 12.5, K, 0.9),

  // ── Measure ─────────────────────────────────────────────────────────────
  'drawing.measure':
    plate(3, 12, 18, 8) +
    `<g transform="rotate(-30 12 7)">${rc(3, 4.5, 18, 5, A, 1.4, AF)}${[6, 9, 12, 15, 18].map((x, i) => ln(x, 4.5, x, i % 2 ? 6.2 : 7, A, 1)).join('')}</g>`,
  'drawing.measure.distance': plate(3, 12, 18, 8) + meas(3, 12, 21, 12) + ln(3, 8.5, 21, 8.5, A, 1.2, dash) + tx(12, 7, 'mm', A, 5),
  'drawing.measure.angle': ln(3, 20, 21, 20) + ln(3, 20, 17, 6) + pa('M14 20 A11 11 0 0 0 10.8 12.2', A, 1.6, 'none', dash) + dt(14, 20, A, 1.7) + dt(10.8, 12.2, A, 1.7) + tx(18.5, 15.5, '°', A, 9),
  'drawing.measure.radius': ci(11, 13, 7.5, B, 1.8, BF) + meas(11, 13, 16.3, 7.7) + tx(18.5, 18.5, 'R', A, 7),
  'drawing.measure.paper': sheet() + view(4.5, 6, 5, 5, B, BF, 1.3) + view(14.5, 13, 5, 5, B, BF, 1.3) + meas(9.5, 11, 14.5, 13),

  // ── Tables ──────────────────────────────────────────────────────────────
  'drawing.table.parts-list': table(2, 6, [4, 10, 6], 5, 2.6) + header(2, 6, 20) + tx(4, 13.6, '1', K, 3.8) + tx(4, 16.2, '2', K, 3.8) + tx(4, 18.8, '3', K, 3.8),
  'drawing.table.bom': table(2, 8, [5, 9, 6], 5, 2.6) + header(2, 8, 20) + pa('M8 2 L12 0.5 L16 2 V5.5 L12 7 L8 5.5 Z', B, 1.1, BF) + pa('M8 2 L12 3.5 L16 2 M12 3.5 V7', B, 0.8),
  'drawing.table.balloon': view(2.5, 13, 10, 8) + ln(7.5, 17, 14.5, 10, A, 1.2) + dt(7.5, 17, A, 1.4) + ci(17, 7.5, 4.6, A, 1.5, AF) + tx(17, 9.8, '1', A, 6.4),
  'drawing.table.auto-balloon':
    view(2.5, 13, 9, 8) + [[6, 5, '1'], [14, 9, '2'], [19, 16, '3']].map(([x, y, t]) => ci(x as number, y as number, 3.2, A, 1.3, AF) + tx(x as number, (y as number) + 1.7, t as string, A, 4.6)).join('') + bolt,
  'drawing.table.renumber': table(2, 4, [5, 15], 4, 3.2) + tx(4.5, 9.6, '3', K, 4.4) + tx(4.5, 12.8, '1', K, 4.4) + tx(4.5, 16, '2', K, 4.4) + pa('M13 20.5 H21 M18.5 18 L21 20.5 L18.5 23', A, 1.4) + tx(13, 19.5, '1 2 3', A, 3.8),
  'drawing.table.hole': table(2, 10, [5, 5, 5, 5], 4, 2.6) + header(2, 10, 20) + ci(5, 5, 2.3, B, 1.4, BF) + ci(12, 5, 2.3, B, 1.4, BF) + ci(19, 5, 2.3, B, 1.4, BF),
  'drawing.table.revision': table(2, 9, [4, 10, 6], 4, 2.8) + header(2, 9, 20) + pa('M12 1.5 L16 7.8 H8 Z', A, 1.3, AF) + tx(12, 6.9, 'A', A, 4),
  'drawing.table.general': table(2, 5, [6, 7, 7], 5, 2.8) + header(2, 5, 20),
  'drawing.table.bend': table(2, 11, [6, 7, 7], 4, 2.4) + header(2, 11, 20) + pa('M3 8 H10 A3 3 0 0 0 13 5 V1.5', B, 1.8),
  'drawing.table.thread': table(2, 11, [6, 7, 7], 4, 2.4) + header(2, 11, 20) + pa('M6 1.5 V9 M18 1.5 V9', B, 1.4) + [2, 4.5, 7].map((y) => ln(6, y, 18, y + 1.5, B, 0.9)).join(''),
  'drawing.table.location': table(2, 11, [6, 7, 7], 4, 2.4) + header(2, 11, 20) + ln(12, 1.5, 12, 9.5, K, 0.8) + ln(8, 5.5, 16, 5.5, K, 0.8) + dt(12, 5.5, A, 1.8),
  'drawing.table.edit': table(2, 8, [6, 7, 7], 5, 2.6) + header(2, 8, 20) + pencil,

  // ── Review ──────────────────────────────────────────────────────────────
  'drawing.update': sheet() + turn(12, 12.5, 5),
  'drawing.check': sheet() + view(5, 6.5, 8, 6) + tick,
  'drawing.compare': sheet(1.5, 4, 11, 14) + sheet(11.5, 6, 11, 14) + view(3.5, 7, 6, 4, B, BF, 1.2) + view(13.5, 9, 6, 4, A, AF, 1.4) + tx(12, 23, '≠', A, 7),
  'drawing.replace-model':
    pa('M3 9 L7 7 L11 9 V13 L7 15 L3 13 Z', B, 1.3, BF) + pa('M13 11 L17 9 L21 11 V15 L17 17 L13 15 Z', A, 1.4, AF) + pa('M6 4 C 10 1.5, 15 2, 17 6.5', K, 1.2) + head(17.3, 7.4, Math.PI / 2.4, K, 2.2) + pa('M18 20.5 C 14 23, 9 22.5, 7 18', K, 1.2) + head(6.8, 17.1, -Math.PI / 1.7, K, 2.2),
  'drawing.revise': pa('M5 6 L9.5 13.5 H0.5 Z', K, 1.2) + tx(5, 12.4, 'A', K, 4.2) + pa('M11 11 H15', K, 1.2) + head(16, 11, 0, K, 2.4) + pa('M19 4 L24 12.5 H14 Z', A, 1.4, AF) + tx(19, 11.3, 'B', A, 4.6) + sheet(4, 15, 16, 7),
  'drawing.revision-tag': view(3, 12, 11, 9) + pa('M18 3 L23 11.5 H13 Z', A, 1.4, AF) + tx(18, 10.4, 'A', A, 4.8) + ln(14.5, 12, 12, 15, A, 1.1),
  'drawing.revision': sheetTb() + pa('M8 5.5 L13 13.5 H3 Z', A, 1.4, AF) + tx(8, 12.4, 'A', A, 4.8) + rc(13.5, 16.5, 8, 4, A, 1.2, AF),
  'drawing.print':
    rc(6, 2.5, 12, 6, K, 1.2, PAPER) + rc(2.5, 8.5, 19, 9, K, 1.5, 'rgba(148,163,184,0.25)') + rc(6, 14, 12, 7.5, K, 1.2, '#fff') + view(8, 15.5, 8, 4, A, AF, 1.2) + dt(18.5, 11, G, 1),
  'drawing.export.pdf': EXPORT_LABEL('PDF'),
  'drawing.export.dxf': EXPORT_LABEL('DXF'),
  'drawing.export.svg': EXPORT_LABEL('SVG'),
} satisfies Record<string, string>
