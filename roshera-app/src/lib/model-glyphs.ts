/**
 * The Part tools' icons, drawn as small solids (Varun 2026-12-14: "what about
 * 3d icons? for modelling the solid"). Each shows the solid the tool leaves:
 * a true isometric view from the front-right-top, as the view cube shows the
 * part, lit from the upper left so the top face is lightest, the front face
 * mid and the right face darkest.
 *
 *  - blue: the part;
 *  - amber: what the tool adds or changes (the rounded edge, the copy, the
 *    face pulled);
 *  - red: what it takes away or finds wrong (a cut, a clash);
 *  - dashed: a reference (a mirror plane, the shape a cut removes).
 *
 * Plain strings (the inner markup of a 24 x 24 SVG) with no imports, so the
 * app and the review sheet draw the very same pictures. Gradient and clip ids
 * carry the icon's own key, so many icons can share one page.
 */

export type V3 = readonly [number, number, number]
export interface Palette {
  top: string
  front: string
  right: string
  edge: string
}

export const BLUE: Palette = { top: '#d6ecff', front: '#7cbcf5', right: '#2f8fe0', edge: '#0d4a85' }
export const AMBER: Palette = { top: '#ffe1a6', front: '#ffbf47', right: '#f29d0b', edge: '#8a5500' }
export const RED: Palette = { top: '#ffc9c2', front: '#ff7a66', right: '#e8472e', edge: '#8a2412' }
export const DARK = 'currentColor' // the text colour, so it shows on light and dark

// A cube 12 units on a side, with its corner at the origin, fills the square.
export const P = ([x, y, z]: V3): [number, number] => [3.5 + (x + y) * 0.7071, 16.9 + (x - y - 2 * z) * 0.4082]
export const f = (n: number) => Math.round(n * 100) / 100
export const pts = (ps: readonly V3[]) =>
  ps
    .map(P)
    .map(([a, b]) => `${f(a)},${f(b)}`)
    .join(' ')
export const poly = (ps: readonly V3[], fill: string, edge: string, extra = '') =>
  `<polygon points="${pts(ps)}" fill="${fill}" stroke="${edge}" stroke-width="0.8" stroke-linejoin="round" ${extra}/>`
export const seg = (a: V3, b: V3, c: string, w = 1.4, extra = '') => {
  const [x1, y1] = P(a)
  const [x2, y2] = P(b)
  return `<line x1="${f(x1)}" y1="${f(y1)}" x2="${f(x2)}" y2="${f(y2)}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" ${extra}/>`
}
export const dashed = 'stroke-dasharray="1.6 1.2"'

/** A box from corner `o`, sides `a` (x), `b` (y), `c` (z): its three faces. */
export function box(o: V3, a: number, b: number, c: number, pal: Palette = BLUE, extra = ''): string {
  const [x0, y0, z0] = o
  const [x1, y1, z1] = [x0 + a, y0 + b, z0 + c]
  return (
    poly([[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]], pal.front, pal.edge, extra) +
    poly([[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]], pal.right, pal.edge, extra) +
    poly([[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]], pal.top, pal.edge, extra)
  )
}

/** A box's outline only, dashed: a reference shape. */
export function ghostBox(o: V3, a: number, b: number, c: number, color = '#64748b'): string {
  return box(o, a, b, c, { top: 'none', front: 'none', right: 'none', edge: color }, dashed)
}

/** An upright cylinder: centre of its base `(cx, cy, z0)`. The side is shaded
 *  across, light on the left, by a gradient named after `id`. */
export function cylinder(id: string, cx: number, cy: number, z0: number, r: number, h: number, pal: Palette = BLUE): string {
  const [bx, by] = P([cx, cy, z0])
  const [tx, ty] = P([cx, cy, z0 + h])
  const rx = r * 1.0
  const ry = r * 0.577
  const g = `${id}-side`
  return (
    `<defs><linearGradient id="${g}" x1="0" x2="1" y1="0" y2="0"><stop offset="0" stop-color="${pal.top}"/><stop offset="0.45" stop-color="${pal.front}"/><stop offset="1" stop-color="${pal.right}"/></linearGradient></defs>` +
    `<path d="M${f(tx - rx)},${f(ty)} L${f(bx - rx)},${f(by)} A${f(rx)},${f(ry)} 0 0 0 ${f(bx + rx)},${f(by)} L${f(tx + rx)},${f(ty)} Z" fill="url(#${g})" stroke="${pal.edge}" stroke-width="0.8" stroke-linejoin="round"/>` +
    `<ellipse cx="${f(tx)}" cy="${f(ty)}" rx="${f(rx)}" ry="${f(ry)}" fill="${pal.top}" stroke="${pal.edge}" stroke-width="0.8"/>`
  )
}

/** A flat ellipse on a horizontal plane (a hole's mouth, a circle drawn). */
export function disc(cx: number, cy: number, z: number, r: number, fill: string, stroke: string, extra = ''): string {
  const [x, y] = P([cx, cy, z])
  return `<ellipse cx="${f(x)}" cy="${f(y)}" rx="${f(r)}" ry="${f(r * 0.577)}" fill="${fill}" stroke="${stroke}" stroke-width="0.8" ${extra}/>`
}

/** A straight arrow on screen from `a` to `b` (both model points). */
export function arrow(a: V3, b: V3, c: string, w = 1.5): string {
  const [x1, y1] = P(a)
  const [x2, y2] = P(b)
  const ang = Math.atan2(y2 - y1, x2 - x1)
  const hx = (k: number) => f(x2 - 2.6 * Math.cos(ang + k))
  const hy = (k: number) => f(y2 - 2.6 * Math.sin(ang + k))
  return (
    `<line x1="${f(x1)}" y1="${f(y1)}" x2="${f(x2)}" y2="${f(y2)}" stroke="${c}" stroke-width="${w}" stroke-linecap="round"/>` +
    `<path d="M${f(x2)},${f(y2)} L${hx(0.5)},${hy(0.5)} L${hx(-0.5)},${hy(-0.5)} Z" fill="${c}" stroke="${c}" stroke-width="0.6" stroke-linejoin="round"/>`
  )
}

/** A box whose top-front edge is rounded (`round`) or cut flat (`cut`). */
export function edgeBox(kind: 'round' | 'cut' | 'taper', feature: Palette = AMBER): string {
  const [x0, y0, z0, x1, y1, z1] = [0, 0, 0, 12, 12, 9]
  const r = 5
  // The edge's profile, from the top face down to the front face, at x.
  const profile = (x: number, rr: number): V3[] => {
    if (kind === 'cut') return [[x, y0 + rr, z1], [x, y0, z1 - rr]]
    const n = 8
    return Array.from({ length: n + 1 }, (_, i): V3 => {
      const t = (i / n) * (Math.PI / 2)
      return [x, y0 + rr - rr * Math.sin(t), z1 - rr + rr * Math.cos(t)]
    })
  }
  const rNear = r
  const rFar = kind === 'taper' ? 2 : r
  const atRight = profile(x1, rNear)
  const atLeft = profile(x0, rFar)
  const front: V3[] = [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1 - rNear], [x0, y0, z1 - rFar]]
  const right: V3[] = [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], ...atRight]
  const top: V3[] = [[x0, y0 + rFar, z1], [x1, y0 + rNear, z1], [x1, y1, z1], [x0, y1, z1]]
  const band: V3[] = [...atRight, ...[...atLeft].reverse()]
  return (
    poly(front, BLUE.front, BLUE.edge) +
    poly(right, BLUE.right, BLUE.edge) +
    poly(top, BLUE.top, BLUE.edge) +
    poly(band, kind === 'cut' ? feature.front : feature.top, feature.edge)
  )
}

/** A cube with one face, edge or corner lit amber: the view cube's language
 *  for views and picks. */
export function litCube(lit: 'top' | 'front' | 'right' | 'corner' | 'edge' | 'vertex' | 'all' | 'face'): string {
  const s = 11
  const o: V3 = [0.5, 0.5, 0.5]
  const pal = (face: 'top' | 'front' | 'right'): string => {
    if (lit === 'all') return AMBER[face]
    if (lit === face || (lit === 'face' && face === 'top')) return AMBER[face]
    return BLUE[face]
  }
  const [x0, y0, z0] = o
  const [x1, y1, z1] = [x0 + s, y0 + s, z0 + s]
  let out =
    poly([[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]], pal('front'), BLUE.edge) +
    poly([[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]], pal('right'), BLUE.edge) +
    poly([[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]], pal('top'), BLUE.edge)
  if (lit === 'edge') out += seg([x0, y0, z1], [x1, y0, z1], AMBER.right, 2.4)
  if (lit === 'vertex' || lit === 'corner') {
    const [vx, vy] = P([x1, y0, z1])
    out += `<circle cx="${f(vx)}" cy="${f(vy)}" r="2.3" fill="${AMBER.right}" stroke="#fff" stroke-width="0.8"/>`
  }
  return out
}

/** The model glyphs, by command id. */
export const MODEL_GLYPHS = {
  // ── Sketch ────────────────────────────────────────────────────────────
  // A sketch plane in the part's blue, the drawn profile in amber (round B3,
  // 2026-12-21: no green -- green is the certified stamp's alone).
  'sketch.new':
    poly([[0, 0, 2], [14, 0, 2], [14, 14, 2], [0, 14, 2]], 'rgba(47,143,224,0.14)', BLUE.edge) +
    disc(7, 7, 2, 3.6, 'none', AMBER.right, 'stroke-width="1.6"') +
    seg([3, 3, 2], [11, 3, 2], AMBER.right, 1.6),

  // ── Create ────────────────────────────────────────────────────────────
  'model.extrude':
    poly([[1, 1, 0], [11, 1, 0], [11, 11, 0], [1, 11, 0]], 'none', AMBER.right, 'stroke-width="1.3"') +
    box([1, 1, 0], 10, 10, 6) +
    arrow([6, 6, 7], [6, 6, 13.5], AMBER.right),
  'create.box': box([0.5, 0.5, 0.5], 11, 11, 11),
  'create.cylinder': cylinder('cyl', 6, 6, 0.5, 5.6, 11),
  'create.sphere':
    `<defs><radialGradient id="sph-g" cx="0.36" cy="0.32" r="0.75"><stop offset="0" stop-color="${BLUE.top}"/><stop offset="0.55" stop-color="${BLUE.front}"/><stop offset="1" stop-color="${BLUE.right}"/></radialGradient></defs>` +
    `<circle cx="12" cy="12" r="9" fill="url(#sph-g)" stroke="${BLUE.edge}" stroke-width="0.8"/>` +
    `<ellipse cx="12" cy="12" rx="9" ry="3.2" fill="none" stroke="${BLUE.edge}" stroke-width="0.6" opacity="0.55"/>`,
  'create.cone':
    `<defs><linearGradient id="cone-g" x1="0" x2="1"><stop offset="0" stop-color="${BLUE.top}"/><stop offset="0.45" stop-color="${BLUE.front}"/><stop offset="1" stop-color="${BLUE.right}"/></linearGradient></defs>` +
    `<path d="M12,2.5 L3,18 A9,3.6 0 0 0 21,18 Z" fill="url(#cone-g)" stroke="${BLUE.edge}" stroke-width="0.8" stroke-linejoin="round"/>`,
  'create.torus':
    `<defs><radialGradient id="tor-g" cx="0.4" cy="0.3" r="0.8"><stop offset="0" stop-color="${BLUE.top}"/><stop offset="0.6" stop-color="${BLUE.front}"/><stop offset="1" stop-color="${BLUE.right}"/></radialGradient></defs>` +
    `<path d="M2.5,12.5 A9.5,5.6 0 1 0 21.5,12.5 A9.5,5.6 0 1 0 2.5,12.5 Z M8,11.4 A4,1.9 0 1 1 16,11.4 A4,1.9 0 1 1 8,11.4 Z" fill="url(#tor-g)" fill-rule="evenodd" stroke="${BLUE.edge}" stroke-width="0.8"/>`,

  // ── Modify ────────────────────────────────────────────────────────────
  'model.fillet': edgeBox('round'),
  'model.fillet-variable': edgeBox('taper'),
  'model.fillet-linear': edgeBox('taper'),
  'model.fillet-stations':
    edgeBox('round') +
    [2, 6, 10]
      .map((x) => {
        const [px, py] = P([x, 1.5, 7.5])
        return `<circle cx="${f(px)}" cy="${f(py)}" r="1.1" fill="${DARK}"/>`
      })
      .join(''),
  'model.chamfer': edgeBox('cut'),
  'model.shell': (() => {
    const t = 1.6
    const [x0, y0, x1, y1, z1, d] = [0.5, 0.5, 11.5, 11.5, 9, 6]
    const open: V3[] = [[x0 + t, y0 + t, z1], [x1 - t, y0 + t, z1], [x1 - t, y1 - t, z1], [x0 + t, y1 - t, z1]]
    return (
      `<defs><clipPath id="shell-c"><polygon points="${pts(open)}"/></clipPath></defs>` +
      box([x0, y0, 0.5], 11, 11, z1 - 0.5) +
      poly(open, '#0d4a85', BLUE.edge) +
      `<g clip-path="url(#shell-c)">` +
      poly([[x0 + t, y0 + t, z1], [x0 + t, y1 - t, z1], [x0 + t, y1 - t, z1 - d], [x0 + t, y0 + t, z1 - d]], '#2f8fe0', BLUE.edge) +
      poly([[x0 + t, y1 - t, z1], [x1 - t, y1 - t, z1], [x1 - t, y1 - t, z1 - d], [x0 + t, y1 - t, z1 - d]], '#7cbcf5', BLUE.edge) +
      poly([[x0 + t, y0 + t, z1 - d], [x1 - t, y0 + t, z1 - d], [x1 - t, y1 - t, z1 - d], [x0 + t, y1 - t, z1 - d]], '#1f6fc0', BLUE.edge) +
      `</g>`
    )
  })(),
  'model.press-pull':
    box([0.5, 0.5, 0.5], 11, 11, 7, { ...BLUE, top: AMBER.top }) +
    arrow([6, 6, 8], [6, 6, 14.5], AMBER.right),

  // ── Combine ───────────────────────────────────────────────────────────
  // Two shapes become one: a boss standing on a plate.
  'boolean.union': box([0, 0, 0], 12, 12, 4.5) + cylinder('uni', 6, 6, 4.5, 3.6, 7),
  'boolean.subtract':
    box([0.5, 0.5, 0.5], 11, 11, 8) +
    disc(6, 6, 8.5, 3.6, '#0d4a85', BLUE.edge) +
    disc(6, 6, 12.5, 3.6, 'none', RED.right, dashed) +
    seg([6 - 2.55, 6 + 2.55, 8.5], [6 - 2.55, 6 + 2.55, 12.5], RED.right, 0.9, dashed) +
    seg([6 + 2.55, 6 - 2.55, 8.5], [6 + 2.55, 6 - 2.55, 12.5], RED.right, 0.9, dashed),
  'boolean.intersect':
    ghostBox([-1, 3, 0], 10, 10, 9) + ghostBox([3, -1, 2], 10, 10, 9) + box([3, 3, 2], 6, 6, 7),

  // ── Arrange ───────────────────────────────────────────────────────────
  'tool.move':
    box([2, 2, 1], 7, 7, 7) +
    arrow([5.5, 5.5, 8], [5.5, 5.5, 14.5], '#2f8fe0', 1.3) +
    arrow([9, 5.5, 4.5], [15.5, 5.5, 4.5], '#e8472e', 1.3) +
    arrow([5.5, 2, 4.5], [5.5, -4.5, 4.5], '#20a35a', 1.3),
  'tool.rotate':
    box([2.5, 2.5, 1], 7, 7, 7) +
    `<path d="M4.5,8.5 A9,4.2 0 1 0 15.5,5" fill="none" stroke="${AMBER.right}" stroke-width="1.5" stroke-linecap="round"/>` +
    `<path d="M15.5,5 l-0.6,3 l2.8,-1.1 Z" fill="${AMBER.right}" stroke="${AMBER.right}" stroke-width="0.6" stroke-linejoin="round"/>`,
  'tool.transform-space':
    arrow([3, 9, 1], [3, 9, 12], '#2f8fe0', 1.4) + arrow([3, 9, 1], [13, 9, 1], '#e8472e', 1.4) + arrow([3, 9, 1], [3, -1, 1], '#20a35a', 1.4),
  'pattern.mirror':
    box([1, 1, 0], 4.5, 9, 8) +
    poly([[6.5, -2, 0], [6.5, 14, 0], [6.5, 14, 12], [6.5, -2, 12]], 'rgba(100,116,139,0.12)', '#475569', dashed) +
    box([8, 1, 0], 4.5, 9, 8, AMBER),
  // Drawn back to front, so the nearer copies cover the farther.
  'pattern.circular':
    disc(6, 6, 0, 6.5, 'none', '#64748b', dashed) +
    cylinder('cp3', 1.4, 10.6, 0, 2.1, 5, AMBER) +
    cylinder('cp4', 1.4, 1.4, 0, 2.1, 5) +
    cylinder('cp1', 10.6, 10.6, 0, 2.1, 5, AMBER) +
    cylinder('cp2', 10.6, 1.4, 0, 2.1, 5, AMBER),
  'pattern.linear': box([-3, 3, 0], 5, 5, 6) + box([3.5, 3, 0], 5, 5, 6, AMBER) + box([10, 3, 0], 5, 5, 6, AMBER),

  // ── Inspect ───────────────────────────────────────────────────────────
  'inspect.measure':
    box([0.5, 2, 0.5], 11, 8, 6) +
    seg([0.5, 0.5, 0.5], [0.5, -1.5, 0.5], DARK, 0.7) +
    seg([11.5, 0.5, 0.5], [11.5, -1.5, 0.5], DARK, 0.7) +
    arrow([6, -0.8, 0.5], [11.5, -0.8, 0.5], AMBER.right, 1.2) +
    arrow([6, -0.8, 0.5], [0.5, -0.8, 0.5], AMBER.right, 1.2),
  'inspect.distance': (() => {
    const [ax, ay] = P([1, 6, 9])
    const [bx, by] = P([11, 6, 1])
    return (
      `<line x1="${f(ax)}" y1="${f(ay)}" x2="${f(bx)}" y2="${f(by)}" stroke="${AMBER.right}" stroke-width="1.4" stroke-dasharray="2 1.4"/>` +
      `<circle cx="${f(ax)}" cy="${f(ay)}" r="2.4" fill="${BLUE.front}" stroke="${BLUE.edge}" stroke-width="0.8"/>` +
      `<circle cx="${f(bx)}" cy="${f(by)}" r="2.4" fill="${BLUE.front}" stroke="${BLUE.edge}" stroke-width="0.8"/>`
    )
  })(),
  'inspect.dimensions':
    box([0.5, 2, 0.5], 9, 8, 6) +
    arrow([5, -0.8, 0.5], [9.5, -0.8, 0.5], AMBER.right, 1.1) +
    arrow([5, -0.8, 0.5], [0.5, -0.8, 0.5], AMBER.right, 1.1) +
    arrow([11.2, 6, 3.5], [11.2, 6, 6.5], AMBER.right, 1.1) +
    arrow([11.2, 6, 3.5], [11.2, 6, 0.5], AMBER.right, 1.1),
  'inspect.mass': (() => {
    const [cx, cy] = P([6, 6, 6])
    return (
      box([0.5, 0.5, 0.5], 11, 11, 11, { top: 'rgba(199,216,253,0.55)', front: 'rgba(130,166,243,0.45)', right: 'rgba(47,143,224,0.45)', edge: BLUE.edge }) +
      `<circle cx="${f(cx)}" cy="${f(cy)}" r="3.2" fill="#fff" stroke="${DARK}" stroke-width="0.9"/>` +
      `<path d="M${f(cx)},${f(cy)} L${f(cx)},${f(cy - 3.2)} A3.2,3.2 0 0 1 ${f(cx + 3.2)},${f(cy)} Z M${f(cx)},${f(cy)} L${f(cx)},${f(cy + 3.2)} A3.2,3.2 0 0 1 ${f(cx - 3.2)},${f(cy)} Z" fill="${DARK}"/>`
    )
  })(),
  'inspect.interference': box([0, 4, 0], 8, 8, 8) + box([4, 0, 3], 8, 8, 6) + box([4, 4, 3], 4, 0.01, 5, RED) + box([4, 0, 3], 4, 4, 0.01, RED),
  'inspect.section': (() => {
    const cut: V3[] = [[0.5, 6, 0.5], [11.5, 6, 0.5], [11.5, 6, 11.5], [0.5, 6, 11.5]]
    return (
      `<defs><pattern id="sec-h" width="2.2" height="2.2" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="2.2" height="2.2" fill="${AMBER.top}"/><line x1="0" y1="0" x2="0" y2="2.2" stroke="${AMBER.right}" stroke-width="0.9"/></pattern></defs>` +
      box([0.5, 6, 0.5], 11, 5.5, 11) +
      poly(cut, 'url(#sec-h)', AMBER.edge) +
      ghostBox([0.5, 0.5, 0.5], 11, 5.5, 11)
    )
  })(),

  // ── The Blackboard's step rows (2026-12-21): the two operations a row can
  // name that no ribbon tool draws -- checking the part (its certificate)
  // and a GD&T datum. Same language: the part in blue, the act in amber.
  // The check is an inspection glass over the part (round B3: no tick -- the
  // tick is the green certified stamp's alone, drawn as the row's badge).
  'board.check': (() => {
    const [cx, cy] = P([12, 0, 4])
    const lx = cx - 0.6
    const ly = cy - 2.2
    return (
      box([0.5, 2.5, 0.5], 10, 9, 8) +
      `<line x1="${f(lx + 3.3)}" y1="${f(ly + 3.3)}" x2="${f(lx + 6.6)}" y2="${f(ly + 6.6)}" stroke="${AMBER.edge}" stroke-width="2.6" stroke-linecap="round"/>` +
      `<circle cx="${f(lx)}" cy="${f(ly)}" r="4.5" fill="${AMBER.top}" fill-opacity="0.7" stroke="${AMBER.right}" stroke-width="1.8"/>` +
      `<path d="M${f(lx - 2.4)},${f(ly - 0.6)} A2.6,2.6 0 0 1 ${f(lx - 0.6)},${f(ly - 2.4)}" fill="none" stroke="#fff" stroke-width="1" stroke-linecap="round"/>`
    )
  })(),
  'board.datum': (() => {
    // A plate, the datum triangle on its top face, and the boxed letter on a leader.
    const [tx, ty] = P([6, 6, 5])
    return (
      box([0.5, 0.5, 0.5], 11, 11, 4.5) +
      `<path d="M${f(tx - 2.6)},${f(ty)} L${f(tx + 2.6)},${f(ty)} L${f(tx)},${f(ty - 3.2)} Z" fill="${AMBER.right}" stroke="${AMBER.edge}" stroke-width="0.7" stroke-linejoin="round"/>` +
      `<line x1="${f(tx)}" y1="${f(ty - 3.2)}" x2="${f(tx)}" y2="${f(ty - 7.4)}" stroke="${DARK}" stroke-width="0.9"/>` +
      `<rect x="${f(tx - 3.4)}" y="${f(ty - 14.2)}" width="6.8" height="6.8" fill="#fff" stroke="${DARK}" stroke-width="0.9"/>` +
      `<text x="${f(tx)}" y="${f(ty - 8.7)}" text-anchor="middle" font-family="Arial, sans-serif" font-size="5.6" font-weight="700" fill="#0d4a85">A</text>`
    )
  })(),

  // ── View and pick: the view cube's language ──────────────────────────
  'view.isometric': litCube('corner'),
  'view.front': litCube('front'),
  'view.top': litCube('top'),
  'view.right': litCube('right'),
  'view.focus':
    box([3, 3, 3], 6, 6, 6) +
    `<path d="M2,7 V2 H7 M17,2 H22 V7 M22,17 V22 H17 M7,22 H2 V17" fill="none" stroke="${AMBER.right}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>`,
  'view.grid':
    Array.from({ length: 5 }, (_, i) => seg([i * 3, 0, 0], [i * 3, 12, 0], '#64748b', 0.8) + seg([0, i * 3, 0], [12, i * 3, 0], '#64748b', 0.8)).join(''),
  'pick.part': litCube('all'),
  'pick.face': litCube('face'),
  'pick.edge': litCube('edge'),
  'pick.vertex': litCube('vertex'),
} satisfies Record<string, string>

/** A model glyph's name: the command id it draws. */
export type ModelGlyphName = keyof typeof MODEL_GLYPHS

/** A model glyph as a whole 24 x 24 SVG document. */
export function modelGlyphSvg(id: string, size = 24): string {
  const inner = (MODEL_GLYPHS as Record<string, string>)[id] ?? ''
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">${inner}</svg>`
}
