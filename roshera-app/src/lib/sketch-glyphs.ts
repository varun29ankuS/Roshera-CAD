/**
 * The sketch tools' icons, drawn flat (Varun 2026-12-14: "the tool icons are
 * not self explanatory ... we can learn a lot from solidcraft"). Learned from
 * how SolidCraft's toolbar reads -- one simple shape per tool, drawn on the
 * toolbar itself, the result of the tool shown, even weight -- and drawn here
 * in our own language, not copied:
 *
 *  - green: the sketch geometry the tool draws or works on (the Ocean & green
 *    palette, Varun 2026-12-15);
 *  - dark dots: sketch points;
 *  - amber: what the tool adds or changes (a constraint's mark, the new
 *    fillet, the offset copy);
 *  - dashed grey: construction;
 *  - red: what the tool removes (trim).
 *
 * Each glyph is the inner markup of a 24 x 24 SVG. Plain strings with no
 * imports, so the app and the review sheet draw the very same icons.
 */

const G = '#20a35a' // geometry
const F = 'rgba(32,163,90,0.16)' // a closed shape's fill
const P = 'currentColor' // points: the text colour, so they show on light and dark
const A = '#f29d0b' // what the tool adds or changes
const X = '#8fa3b8' // construction
const R = '#e8472e' // removed

// Bold and big (Varun 2026-12-14: "circle should look like circle, arc
// should look like arc ... right now they are not visible"): heavy strokes,
// the shape filling the square, a light fill on closed shapes, few marks.
const W = 2.6
const line = (x1: number, y1: number, x2: number, y2: number, c = G, extra = '', w = W) =>
  `<line x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}" stroke="${c}" stroke-width="${w}" stroke-linecap="round" ${extra}/>`
const dot = (x: number, y: number, c = P, r = 2.1) => `<circle cx="${x}" cy="${y}" r="${r}" fill="${c}"/>`
const path = (d: string, c = G, extra = '', w = W) =>
  `<path d="${d}" fill="none" stroke="${c}" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round" ${extra}/>`
const shape = (d: string, c = G) =>
  `<path d="${d}" fill="${F}" stroke="${c}" stroke-width="${W}" stroke-linecap="round" stroke-linejoin="round"/>`
const ring = (x: number, y: number, r: number, c = G, fill = 'none', w = W) =>
  `<circle cx="${x}" cy="${y}" r="${r}" fill="${fill}" stroke="${c}" stroke-width="${w}"/>`
const dashed = 'stroke-dasharray="3 2.4"'
const label = (x: number, y: number, t: string, c = A, size = 8.5) =>
  `<text x="${x}" y="${y}" font-family="ui-sans-serif,system-ui,sans-serif" font-size="${size}" font-weight="800" fill="${c}" text-anchor="middle">${t}</text>`
const box = (x: number, y: number, w: number, h: number, c = G, fill = F) =>
  `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="0.5" fill="${fill}" stroke="${c}" stroke-width="${W}" stroke-linejoin="round"/>`

export const SKETCH_GLYPHS = {
  // ── Draw: the shape itself, big ───────────────────────────────────────
  line: line(4, 20, 20, 4) + dot(4, 20) + dot(20, 4),
  'centre-line': line(2.5, 12, 21.5, 12, X, 'stroke-dasharray="7 2.5 2 2.5"') + dot(12, 12, A, 2.3),
  spline: path('M3 18 C 7 2, 15 22, 21 6') + dot(3, 18) + dot(21, 6),
  rectangle: box(3, 6, 18, 12) + dot(3, 6) + dot(21, 18),
  'centre-rectangle': box(3, 6, 18, 12) + dot(12, 12, A, 2.4) + dot(21, 6),
  circle: ring(12, 12, 9, G, F) + dot(12, 12),
  polygon: shape('M12 3 L20 7.5 L20 16.5 L12 21 L4 16.5 L4 7.5 Z'),
  slot: shape('M8 7 H16 A5 5 0 0 1 16 17 H8 A5 5 0 0 1 8 7 Z') + dot(8, 12, A, 1.9) + dot(16, 12, A, 1.9),
  arc: path('M3 18 A10 10 0 0 1 21 18') + dot(3, 18) + dot(12, 8.3, A, 2.2) + dot(21, 18),
  'centre-arc': path('M4 15 A8.5 8.5 0 0 1 20 15') + line(12, 19, 4, 15, X, dashed, 1.6) + line(12, 19, 20, 15, X, dashed, 1.6) + dot(12, 19, A, 2.3),
  point: line(12, 4, 12, 20, X, '', 1.6) + line(4, 12, 20, 12, X, '', 1.6) + dot(12, 12, P, 3.2),

  // ── Constrain: the relationship, plainly ──────────────────────────────
  dimension:
    line(4, 20, 4, 9, X, '', 1.8) + line(20, 20, 20, 9, X, '', 1.8) + line(5, 12, 19, 12, P, '', 2) +
    `<path d="M4.5 12 l3.6 -2.4 v4.8 Z M19.5 12 l-3.6 -2.4 v4.8 Z" fill="${P}"/>` + label(12, 8.5, '40', P, 8),
  horizontal: line(3, 16, 21, 16) + dot(3, 16) + dot(21, 16) + label(12, 10.5, 'H'),
  vertical: line(15, 3, 15, 21) + dot(15, 3) + dot(15, 21) + label(7.5, 15, 'V'),
  coincident: line(3, 19, 12, 10) + line(12, 10, 21, 17) + ring(12, 10, 4, A, 'none', 2.2) + dot(12, 10),
  'point-on-curve': path('M3 19 A13 13 0 0 1 21 8') + ring(12.5, 11, 3.6, A, 'none', 2.2) + dot(12.5, 11),
  midpoint: line(3, 16, 21, 16) + dot(3, 16) + dot(21, 16) + `<path d="M12 7 L16 13 H8 Z" fill="${A}"/>` + dot(12, 16),
  parallel: line(4, 19, 12, 4) + line(12, 20, 20, 5) ,
  perpendicular: line(6, 3, 6, 20) + line(6, 20, 21, 20) + path('M6 13.5 H12.5 V20', A, '', 2.2),
  equal: line(3, 7, 21, 7) + line(3, 17, 21, 17) + label(12, 15, '=', A, 9),
  tangent: ring(12, 14, 7, G, F) + line(2.5, 7, 21.5, 7) + dot(12, 7, A, 2.5),
  concentric: ring(12, 12, 9) + ring(12, 12, 4.5) + dot(12, 12, A, 2.3),
  symmetric:
    line(12, 2.5, 12, 21.5, X, 'stroke-dasharray="4 2 1.5 2"', 1.8) +
    `<path d="M3 12 L8.5 7.5 L8.5 16.5 Z M21 12 L15.5 7.5 L15.5 16.5 Z" fill="${A}"/>`,
  fix: line(3, 20, 12, 11) + dot(12, 11) + `<rect x="12.5" y="13" width="9" height="8" rx="1.5" fill="${A}"/>` + path('M14.5 13 V10.5 A2.5 2.5 0 0 1 19.5 10.5 V13', A, '', 2.2),

  // ── Modify: the result, the change in amber, what goes in red ─────────
  trim: line(3, 12, 13, 12) + line(13, 12, 21, 12, R, dashed) + line(13, 3, 13, 21) + path('M16 6.5 L20.5 11 M20.5 6.5 L16 11', R, '', 2.2),
  extend: line(3, 12, 11, 12) + line(11, 12, 18, 12, A, dashed) + line(20.5, 3, 20.5, 21) + path('M15 8.5 L18.5 12 L15 15.5', A),
  offset: path('M3 20 A14 14 0 0 1 17 6') + path('M8 21 A15 15 0 0 1 21 9.5', A),
  fillet: path('M4 3 V11 A9 9 0 0 0 13 20 H21') + path('M4 11 A9 9 0 0 0 13 20', A),
  chamfer: path('M4 3 V12 L12 20 H21') + path('M4 12 L12 20', A),
  mirror: line(12, 2.5, 12, 21.5, X, 'stroke-dasharray="4 2 1.5 2"', 1.8) + shape('M3 18 L9.5 18 L9.5 6 Z') + shape('M21 18 L14.5 18 L14.5 6 Z', A),
  'circular-pattern': ring(12, 12, 7.5, X, 'none', 1.6) + ring(12, 4.5, 2.6, G, F) + ring(18.5, 15.8, 2.6, A, 'none') + ring(5.5, 15.8, 2.6, A, 'none'),
  'linear-pattern': box(2.5, 8, 5.5, 7) + box(9.5, 8, 5.5, 7, A, 'none') + box(16.5, 8, 5.5, 7, A, 'none') + path('M3 19.5 H20 M17.5 17 L20 19.5 L17.5 22', X, '', 1.6),

  // ── Edit ──────────────────────────────────────────────────────────────
  select: `<path d="M6 2.5 L6 19.5 L10.2 15.4 L13.2 21.5 L16 20.2 L13 14.3 L18.8 14.3 Z" fill="${P}" stroke="${P}" stroke-width="1.2" stroke-linejoin="round"/>`,
  construction: line(4, 20, 20, 4, X, 'stroke-dasharray="3.6 2.6"') + dot(4, 20, X) + dot(20, 4, X),
  delete: line(4, 18, 14, 8) + dot(4, 18) + dot(14, 8) + path('M14 14 L21 21 M21 14 L14 21', R, '', 2.6),
} satisfies Record<string, string>

/** A sketch glyph's name. */
export type SketchGlyphName = keyof typeof SKETCH_GLYPHS

/** A glyph as a whole 24 x 24 SVG document. */
export function sketchGlyphSvg(name: string, size = 24): string {
  const inner = (SKETCH_GLYPHS as Record<string, string>)[name] ?? ''
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24">${inner}</svg>`
}
