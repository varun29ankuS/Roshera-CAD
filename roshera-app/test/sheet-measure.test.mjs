// Run: node --experimental-strip-types --test test/sheet-measure.test.mjs
//
// Measure and Add dimension on a drawing sheet (Varun 2026-12-15: "even in
// drawing ... there are no annotate tools, no measuring tools ... nothing for
// user to measure in drawing"). A view's line work is in VIEW space -- the
// part's own millimetres, projected -- placed on the paper at the view's
// position and scale (the kernel's svg.rs: `translate(x, H - y) scale(s, -s)`,
// so with y measured UP the paper, sheet = position + scale * view). A
// measurement taken in view space is therefore in the part's millimetres,
// whatever the view's scale. These tests pin that mapping, the snapping, the
// numbers, and the honest refusals: a pictorial view draws lengths
// foreshortened, and two views can be drawn at different scales.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  dimensionChoices,
  formatMeasurement,
  measure,
  pickAt,
  sheetToView,
  viewGeometry,
  viewToSheet,
} from '../src/lib/sheet-measure.ts'

const close = (a, b, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`)

/** A FRONT view of a 40 x 20 plate with a Ø12 hole at (10, 10), drawn at 1:2
 *  with its origin at (100, 80) on the paper. Edges carry their lineage. */
function plateView(over = {}) {
  return {
    id: 'v-front',
    name: 'FRONT',
    projection: { kind: 'front' },
    position_mm: [100, 80],
    scale: 0.5,
    polylines: [
      { points: [[0, 0], [40, 0]] }, // bottom
      { points: [[40, 0], [40, 20]] }, // right
      { points: [[40, 20], [0, 20]] }, // top
      { points: [[0, 20], [0, 0]] }, // left
      { points: [[0, 0], [30, 20]] }, // a slanted edge, for angles
    ],
    polyline_sources: [
      { edge_id: 1, face_ids: [10, 11], role: 'silhouette' },
      { edge_id: 2, face_ids: [10, 12], role: 'silhouette' },
      { edge_id: 3, face_ids: [10, 13], role: 'silhouette' },
      { edge_id: 4, face_ids: [10, 14], role: 'silhouette' },
      { edge_id: null, face_ids: [], role: 'edge' },
    ],
    circles: [{ cx: 10, cy: 10, r: 6, face_ids: [10, 20] }],
    hidden_polylines: [{ points: [[34, 0], [34, 20]] }],
    hidden_circles: [],
    ellipses: [],
    show_hidden: true,
    ...over,
  }
}

test('a view point and its place on the paper are one mapping, both ways (y up the paper)', () => {
  const v = plateView()
  // The plate's corner (40, 20) sits at 100 + 0.5*40, 80 + 0.5*20 on the paper.
  assert.deepEqual(viewToSheet([40, 20], v), [120, 90])
  assert.deepEqual(sheetToView([120, 90], v), [40, 20])
  const p = sheetToView(viewToSheet([13.25, -7.5], v), v)
  close(p[0], 13.25)
  close(p[1], -7.5)
})

test("a view's geometry: its edges with their lineage, its circles, hidden lines only while shown", () => {
  const g = viewGeometry(plateView())
  assert.equal(g.segments.length, 6, 'five visible edges and one hidden')
  assert.deepEqual(g.segments[0].faces, [10, 11])
  assert.equal(g.segments[0].edge, 1)
  assert.equal(g.segments[4].edge, null, 'a segment with no lineage says so')
  assert.equal(g.segments[5].hidden, true)
  assert.equal(g.circles.length, 1)
  assert.equal(viewGeometry(plateView({ show_hidden: false })).segments.length, 5, 'hidden lines removed are not picked')
  assert.equal(g.pictorial, false)
  assert.equal(viewGeometry(plateView({ projection: { kind: 'isometric' } })).pictorial, true)
  assert.equal(viewGeometry(plateView({ projection: { kind: 'custom', rotation: [1, 0, 0, 0, 1, 0, 0, 0, 1] } })).pictorial, true)
})

test('a polyline of several points is several segments, each keeping its polyline lineage', () => {
  const g = viewGeometry(plateView({ polylines: [{ points: [[0, 0], [10, 0], [10, 5]] }], polyline_sources: [{ edge_id: 7, face_ids: [1, 2], role: 'edge' }], circles: [], hidden_polylines: [] }))
  assert.equal(g.segments.length, 2)
  assert.ok(g.segments.every((s) => s.edge === 7))
})

test('a click snaps to an end, then a centre, then a midpoint, then a line or a circle', () => {
  const g = viewGeometry(plateView())
  const end = pickAt(g, [40.3, 19.8], 1)
  assert.equal(end.kind, 'point')
  assert.equal(end.snap, 'end')
  assert.deepEqual(end.at, [40, 20])
  // The two edges that end at (40, 20) name the vertex by the faces that meet there.
  assert.deepEqual([...end.vertexFaces].sort((a, b) => a - b), [10, 12, 13])
  const centre = pickAt(g, [10.4, 9.7], 1)
  assert.equal(centre.snap, 'centre')
  assert.deepEqual(centre.at, [10, 10])
  const mid = pickAt(g, [20.2, 0.3], 1)
  assert.equal(mid.snap, 'mid', 'the bottom edge is 40 long: its middle is (20, 0)')
  const line = pickAt(g, [30, 0.6], 1)
  assert.equal(line.kind, 'line')
  assert.equal(line.edge, 1)
  const circle = pickAt(g, [16.4, 10.3], 1)
  assert.equal(circle.kind, 'circle')
  assert.equal(circle.r, 6)
  assert.equal(pickAt(g, [25, 13], 1), null, 'empty paper picks nothing')
})

test('the tolerance is the caller\'s: a click further away than it picks nothing', () => {
  const g = viewGeometry(plateView())
  assert.equal(pickAt(g, [30, 2], 1), null)
  assert.equal(pickAt(g, [30, 2], 2.5)?.kind, 'line')
})

const P = (x, y, view = 'v-front') => ({ kind: 'point', view, at: [x, y], snap: 'end', vertexFaces: [] })
const L = (a, b, edge = 1, view = 'v-front') => ({ kind: 'line', view, a, b, edge, faces: [1, 2] })
const C = (x, y, r, view = 'v-front') => ({ kind: 'circle', view, c: [x, y], r, faces: [10, 20] })
const front = viewGeometry(plateView())
const views = new Map([['v-front', front]])

test('two points: the distance in the part, with its horizontal and vertical parts', () => {
  const m = measure(P(0, 0), P(30, 40), views)
  assert.equal(m.kind, 'distance')
  close(m.value, 50)
  close(m.dx, 30)
  close(m.dy, 40)
})

test('the scale does not enter: a view at 1:2 measures the part, not the paper', () => {
  // The same two picks on a view drawn at 2:1 give the same part length.
  const big = viewGeometry(plateView({ scale: 2 }))
  const m = measure(P(0, 0), P(40, 0), new Map([['v-front', big]]))
  close(m.value, 40)
})

test('a point and a line: the square distance to the line; two parallel lines: the gap', () => {
  const m = measure(P(10, 15), L([0, 0], [40, 0]), views)
  close(m.value, 15)
  const g = measure(L([0, 0], [0, 20]), L([40, 20], [40, 0], 2), views)
  assert.equal(g.kind, 'distance')
  close(g.value, 40)
})

test('two lines that meet at an angle: the angle between them, not a distance', () => {
  const m = measure(L([0, 0], [40, 0]), L([0, 0], [30, 20], 5), views)
  assert.equal(m.kind, 'angle')
  close(m.degrees, (Math.atan2(20, 30) * 180) / Math.PI, 1e-9)
})

test('a circle alone is its diameter and radius; with a second pick it measures from the centre', () => {
  const one = measure(C(10, 10, 6), null, views)
  assert.equal(one.kind, 'circle')
  assert.equal(one.diameter, 12)
  assert.equal(one.radius, 6)
  const two = measure(C(10, 10, 6), L([40, 0], [40, 20], 2), views)
  close(two.value, 30, 1e-9)
  const centres = measure(C(0, 0, 2), C(3, 4, 1), views)
  close(centres.value, 5)
})

test('the mode decides what a pick may be: Angle wants two lines, Radius a circle', () => {
  assert.equal(measure(P(0, 0), P(3, 4), views, 'angle').kind, 'refused')
  assert.equal(measure(L([0, 0], [40, 0]), null, views, 'angle'), null, 'one line so far: wait for the second')
  assert.equal(measure(P(0, 0), null, views, 'radius').kind, 'refused')
  assert.equal(measure(C(1, 1, 2), null, views, 'radius').kind, 'circle')
  assert.equal(measure(L([0, 0], [40, 0]), L([0, 0], [30, 20], 5), views, 'distance').kind, 'refused', 'no single distance between lines that meet')
  assert.equal(measure(C(1, 1, 2), null, views, 'distance'), null, 'Distance waits for the second pick')
})

test('honest refusals: a pictorial view, two views, the same thing twice', () => {
  const iso = viewGeometry(plateView({ id: 'v-iso', projection: { kind: 'isometric' } }))
  const both = new Map([['v-front', front], ['v-iso', iso], ['v-top', viewGeometry(plateView({ id: 'v-top' }))]])
  const r1 = measure(P(0, 0, 'v-iso'), P(3, 4, 'v-iso'), both)
  assert.equal(r1.kind, 'refused')
  assert.match(r1.reason, /foreshortened/)
  const r2 = measure(P(0, 0), P(3, 4, 'v-top'), both)
  assert.equal(r2.kind, 'refused')
  assert.match(r2.reason, /same view/)
  assert.equal(measure(P(1, 1), P(1, 1), views).kind, 'refused')
})

test('on the paper: between views, in sheet millimetres, each pick placed by its own view', () => {
  const top = viewGeometry(plateView({ id: 'v-top', position_mm: [100, 150], scale: 1 }))
  const both = new Map([['v-front', front], ['v-top', top]])
  // FRONT's corner (0, 20) is at (100, 90); TOP's (0, 0) at (100, 150): 60 mm of paper.
  const m = measure(P(0, 20), P(0, 0, 'v-top'), both, 'paper')
  assert.equal(m.kind, 'distance')
  assert.equal(m.paper, true)
  close(m.value, 60)
})

test('what is read out: millimetres to two places, the angle in degrees, Ø and R', () => {
  assert.deepEqual(formatMeasurement(measure(P(0, 0), P(30, 40), views)), { main: '50.00 mm', detail: 'Δx 30.00  Δy 40.00 mm' })
  assert.equal(formatMeasurement(measure(C(10, 10, 6), null, views)).main, 'Ø 12.00 mm')
  assert.equal(formatMeasurement(measure(C(10, 10, 6), null, views)).detail, 'R 6.00 mm')
  assert.match(formatMeasurement(measure(L([0, 0], [40, 0]), L([0, 0], [30, 20], 5), views)).main, /^33\.69°$/)
})

// ── Add dimension: what the kernel is asked to measure ───────────────────

const lineage = (pick, over) => ({ ...pick, ...over })

test('two parallel edges: one linear dimension across them, along the view\'s horizontal for upright edges', () => {
  const cs = dimensionChoices(L([0, 0], [0, 20], 4), L([40, 0], [40, 20], 2), views)
  assert.equal(cs.length, 1)
  assert.deepEqual(cs[0].request, { kind: 'linear', from: { type: 'edge', edge: 4 }, to: { type: 'edge', edge: 2 }, along: 'horizontal' })
  close(cs[0].preview, 40)
  const flat = dimensionChoices(L([0, 0], [40, 0], 1), L([40, 20], [0, 20], 3), views)
  assert.equal(flat[0].request.along, 'vertical')
})

test('two edges that meet: an angle between them', () => {
  const cs = dimensionChoices(L([0, 0], [40, 0], 1), L([0, 0], [30, 20], 9), views)
  assert.equal(cs.length, 1)
  assert.deepEqual(cs[0].request, { kind: 'angle', from: { type: 'edge', edge: 1 }, to: { type: 'edge', edge: 9 } })
})

test("a circle: its diameter or radius, on the cylinder face the caller resolved", () => {
  const hole = { ...C(10, 10, 6), axisFace: 20 }
  const cs = dimensionChoices(hole, null, views)
  assert.deepEqual(cs.map((c) => c.request), [
    { kind: 'diameter', face: 20 },
    { kind: 'radius', face: 20 },
    { kind: 'callout', callout: 'hole', face: 20 },
  ])
  assert.deepEqual(cs.map((c) => c.label), ['Ø 12.00', 'R 6.00', 'Hole callout'])
  // Which of the rim's faces is the cylinder is the kernel's answer, never a guess.
  assert.match(dimensionChoices(C(10, 10, 6), null, views).refused, /cylinder/)
})

test('two circles: the centres apart, horizontally, vertically or straight', () => {
  const a = { ...C(0, 0, 2), axisFace: 20 }
  const b = { ...C(30, 40, 2), axisFace: 21 }
  const cs = dimensionChoices(a, b, views)
  assert.deepEqual(cs.map((c) => c.request.along), ['horizontal', 'vertical', 'aligned'])
  assert.deepEqual(cs[0].request.from, { type: 'axis', face: 20 })
  assert.deepEqual(cs.map((c) => c.preview), [30, 40, 50])
  // Level centres: only the horizontal distance means anything.
  assert.deepEqual(dimensionChoices(a, { ...C(30, 0, 2), axisFace: 21 }, views).map((c) => c.request.along), ['horizontal'])
})

test('a corner names its vertex by the faces that meet there', () => {
  const corner = { ...P(40, 20), vertexFaces: [10, 12, 13] }
  const cs = dimensionChoices(corner, L([0, 0], [0, 20], 4), views)
  assert.deepEqual(cs[0].request, { kind: 'linear', from: { type: 'vertex', faces: [10, 12, 13] }, to: { type: 'edge', edge: 4 }, along: 'horizontal' })
  close(cs[0].preview, 40)
})

test('what the part cannot name is refused, never guessed', () => {
  // A midpoint and an edge with no lineage are ink, not features of the part.
  const mid = { ...P(20, 0), snap: 'mid' }
  assert.match(dimensionChoices(mid, L([0, 0], [0, 20], 4), views).refused, /midpoint/)
  assert.match(dimensionChoices(L([0, 0], [40, 0], null), L([0, 20], [40, 20], 3), views).refused, /no link back to the part/)
  const iso = viewGeometry(plateView({ id: 'v-iso', projection: { kind: 'isometric' } }))
  const r = dimensionChoices(lineage(L([0, 0], [40, 0], 1), { view: 'v-iso' }), lineage(L([0, 20], [40, 20], 3), { view: 'v-iso' }), new Map([['v-iso', iso]]))
  assert.match(r.refused, /foreshortened/)
})

test('a click on the paper picks in the view under it, the nearest when views are close', async () => {
  const { pickOnSheet } = await import('../src/lib/sheet-measure.ts')
  // FRONT at (100, 80) 1:2; TOP at (100, 100) 1:2 -- TOP's bottom edge (y=0)
  // is 10 mm of paper above FRONT's top edge (y=20 -> 90).
  const top = viewGeometry(plateView({ id: 'v-top', position_mm: [100, 100] }))
  const both = [front, top]
  // 1.5 mm of paper above FRONT's top edge, 8.5 below TOP's: FRONT's edge.
  const p = pickOnSheet(both, [112, 91.5], 2)
  assert.equal(p.view, 'v-front')
  assert.equal(p.kind, 'line')
  assert.equal(p.edge, 3)
  // The tolerance is paper millimetres: at 1:2 a 2 mm reach is 4 mm of the part.
  assert.equal(pickOnSheet(both, [112, 91.9], 2).view, 'v-front')
  assert.equal(pickOnSheet(both, [112, 95], 2), null)
  assert.equal(pickOnSheet(both, [112, 99], 2).view, 'v-top')
})

test('a tool takes one pick or two; a third click starts again', async () => {
  const { nextPicks, picksNeeded } = await import('../src/lib/sheet-measure.ts')
  const a = P(0, 0)
  const b = P(1, 1)
  const c = P(2, 2)
  assert.equal(picksNeeded({ kind: 'measure', mode: 'radius' }), 1)
  assert.equal(picksNeeded({ kind: 'dimension', mode: 'round' }), 1)
  assert.equal(picksNeeded({ kind: 'dimension', mode: 'hole' }), 1)
  assert.equal(picksNeeded({ kind: 'measure', mode: 'any' }), 2)
  assert.equal(picksNeeded({ kind: 'dimension', mode: 'smart' }), 2)
  assert.deepEqual(nextPicks([], a, 2), [a])
  assert.deepEqual(nextPicks([a], b, 2), [a, b])
  assert.deepEqual(nextPicks([a, b], c, 2), [c])
  assert.deepEqual(nextPicks([a], b, 1), [b])
})

test("a dimension tool's kind keeps only its own choices, and says what to pick when none is left", async () => {
  const { choicesFor } = await import('../src/lib/sheet-measure.ts')
  const hole = { ...C(10, 10, 6), axisFace: 20 }
  const all = dimensionChoices(hole, null, views)
  assert.deepEqual(choicesFor('round', all).map((c) => c.request.kind), ['diameter', 'radius'])
  assert.deepEqual(choicesFor('hole', all).map((c) => c.request.kind), ['callout'])
  assert.equal(choicesFor('smart', all).length, 3)
  assert.match(choicesFor('angle', all).refused, /two edges/)
  const lines = dimensionChoices(L([0, 0], [0, 20], 4), L([40, 0], [40, 20], 2), views)
  assert.match(choicesFor('round', lines).refused, /circle/)
  assert.deepEqual(choicesFor('smart', { refused: 'x' }), { refused: 'x' })
})

// The kernel draws curves as polylines (found live 2026-12-15 on a cylinder's
// sheet): a cap seen edge-on is 48 collinear points, a rim facing the view is
// both a true circle AND arcs split at arbitrary angles. Their facet points
// are not ends of anything and must not snap as ends.
const ring = (cx, cy, r, a0, a1, n) => Array.from({ length: n + 1 }, (_, i) => {
  const a = a0 + ((a1 - a0) * i) / n
  return [cx + r * Math.cos(a), cy + r * Math.sin(a)]
})

test('a straight run of many points is one edge: its ends are the run\'s, its middle the run\'s', () => {
  const pts = Array.from({ length: 48 }, (_, i) => [-5 + (10 * i) / 47, 10])
  const g = viewGeometry(plateView({ polylines: [{ points: pts }], polyline_sources: [{ edge_id: 1, face_ids: [1, 2] }], circles: [], hidden_polylines: [] }))
  assert.equal(g.segments.length, 1)
  assert.deepEqual(g.segments[0].a, [-5, 10])
  assert.deepEqual(g.segments[0].b, [5, 10])
  const mid = pickAt(g, [0.1, 10.1], 0.5)
  assert.equal(mid.snap, 'mid')
  close(mid.at[0], 0)
})

test('arcs that retrace a circle already drawn true are that circle, not lines with ends', () => {
  const g = viewGeometry(plateView({
    polylines: [{ points: ring(0, 0, 5, 0, 2.2, 24) }, { points: ring(0, 0, 5, 2.2, 4.4, 24) }, { points: ring(0, 0, 5, 4.4, 2 * Math.PI, 24) }],
    polyline_sources: [{ edge_id: null, face_ids: [0, 2] }, { edge_id: null, face_ids: [0, 2] }, { edge_id: null, face_ids: [0, 2] }],
    circles: [{ cx: 0, cy: 0, r: 5, face_ids: [0, 2] }],
    hidden_polylines: [],
  }))
  assert.equal(g.segments.length, 0)
  assert.equal(g.circles.length, 1)
  // The rim at angle 0 -- where an arc began -- picks the circle, not an end.
  assert.equal(pickAt(g, [5.1, 0], 0.5).kind, 'circle')
})

test('an arc of its own (a fillet) picks as a circle of its radius, only along its span', () => {
  const g = viewGeometry(plateView({
    polylines: [{ points: ring(0, 0, 3, 0, Math.PI / 2, 16) }],
    polyline_sources: [{ edge_id: 9, face_ids: [4, 5] }],
    circles: [],
    hidden_polylines: [],
  }))
  assert.equal(g.segments.length, 0)
  assert.equal(g.circles.length, 1)
  const on = pickAt(g, [3 * Math.SQRT1_2 + 0.05, 3 * Math.SQRT1_2], 0.3)
  assert.equal(on.kind, 'circle')
  assert.equal(on.r, 3)
  assert.equal(measure(on, null, new Map([[g.id, g]])).radius, 3)
  // The arc's own ends are real (where the fillet meets its edges).
  assert.equal(pickAt(g, [3.05, 0], 0.3).snap, 'end')
  // Off the span (the other side of the circle): nothing.
  assert.equal(pickAt(g, [-3.05, 0], 0.3), null)
})

test('a closed square drawn as one polyline is four edges, not a circle through its corners', () => {
  const g = viewGeometry(plateView({ polylines: [{ points: [[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]] }], polyline_sources: [], circles: [], hidden_polylines: [] }))
  assert.equal(g.segments.length, 4)
  assert.equal(g.circles.length, 0)
})

test("a circle seen edge-on, drawn there and back along one line, is one edge between its far ends", () => {
  // Live 2026-12-15: a cylinder's bottom cap in FRONT is 95 points from
  // (5, 0) to (-5, 0) and back to (5, 0).
  const there = Array.from({ length: 48 }, (_, i) => [5 * Math.cos((Math.PI * i) / 47), 0])
  const pts = [...there, ...there.slice(0, -1).reverse()]
  const g = viewGeometry(plateView({ polylines: [{ points: pts }], polyline_sources: [{ edge_id: 0, face_ids: [0, 2] }], circles: [], hidden_polylines: [] }))
  assert.equal(g.segments.length, 1)
  const xs = [g.segments[0].a[0], g.segments[0].b[0]].sort((a, b) => a - b)
  assert.deepEqual(xs, [-5, 5])
  assert.equal(pickAt(g, [1.3, 0.2], 0.5).kind, 'line', 'a facet point is not an end')
})

test('where a hidden line lies under a visible edge, the visible edge (with its lineage) is picked', () => {
  // Live 2026-12-15: a cylinder's top cap in RIGHT is a visible edge with
  // lineage AND, exactly under it, its hidden back half with none.
  const g = viewGeometry(plateView({
    polylines: [{ points: [[-5, 10], [5, 10]] }],
    polyline_sources: [{ edge_id: 1, face_ids: [1, 2] }],
    circles: [],
    hidden_polylines: [{ points: [[-5, 10], [5, 10]] }],
  }))
  const p = pickAt(g, [1.5, 10.1], 0.5)
  assert.equal(p.kind, 'line')
  assert.equal(p.edge, 1)
  // A hidden line alone still picks (for measuring).
  const only = viewGeometry(plateView({ polylines: [], polyline_sources: [], circles: [], hidden_polylines: [{ points: [[-5, 10], [5, 10]] }] }))
  assert.equal(pickAt(only, [1.5, 10.1], 0.5).kind, 'line')
})
