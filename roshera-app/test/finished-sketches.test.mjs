// Run: node --experimental-strip-types --test test/finished-sketches.test.mjs
//
// A finished sketch where a person sees it (sketch audit 2026-12-14: a
// finished sketch was in no tree and no view, every history step read
// "Sketch", and it could not be reopened). The server lists the sketches of
// the part as it is (GET /api/timeline/sketches, with each one's drawing);
// these are the words and shapes the browser, the view and the history make
// of that list.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const lib = () => import('../src/lib/finished-sketches.ts')
const src = (rel) => readFileSync(new URL(`../src/${rel}`, import.meta.url), 'utf8')

const empty = { id: 's', points: [], lines: [], circles: [], splines: [], arcs: [], rectangles: [], ellipses: [], polylines: [], constraint_count: 0 }
const seg = (id, a, b) => ({ id, geometry: { Segment: { start: { x: a[0], y: a[1] }, end: { x: b[0], y: b[1] } } }, is_construction: false })
const RECT = {
  ...empty,
  lines: [seg('a', [-25, -16.5], [25, -16.5]), seg('b', [25, -16.5], [25, 16.5]), seg('c', [25, 16.5], [-25, 16.5]), seg('d', [-25, 16.5], [-25, -16.5])],
}
const sketch = (over) => ({
  sequence: 3,
  name: 'Sketch 2',
  origin: [0, 0, 0],
  u_axis: [1, 0, 0],
  v_axis: [0, 1, 0],
  profiles: 1,
  profile_note: null,
  used_by: [],
  summary: RECT,
  ...over,
})

test('a finished sketch reads by its name, its plane and what it draws', async () => {
  const { sketchWords, planeWords } = await lib()
  assert.equal(planeWords(sketch()), 'XY')
  assert.equal(planeWords(sketch({ u_axis: [1, 0, 0], v_axis: [0, 0, 1] })), 'XZ')
  assert.equal(planeWords(sketch({ u_axis: [0, 1, 0], v_axis: [0, 0, 1] })), 'YZ')
  assert.equal(planeWords(sketch({ origin: [0, 0, 10], u_axis: [0, 1, 0], v_axis: [-1, 0, 0] })), 'Face')
  assert.equal(sketchWords(sketch()), 'Sketch 2 · XY · 4 lines · 50 × 33 mm')
  const circle = { ...empty, circles: [{ id: 'c', cx: 0, cy: 0, radius: 10, is_construction: false }] }
  assert.equal(sketchWords(sketch({ summary: circle })), 'Sketch 2 · XY · 1 circle · 20 × 20 mm')
  assert.equal(sketchWords(sketch({ summary: null })), 'Sketch 2 · XY', 'nothing saved to draw: nothing invented')
})

test('a sketch a feature was built from belongs to that feature; the rest stand alone', async () => {
  const { sketchOfChapter, looseSketches } = await lib()
  const used = sketch({ sequence: 3, used_by: [4] })
  const loose = sketch({ sequence: 7, name: 'Sketch 3', used_by: [] })
  const extrude = { anchor: 4, events: [4, 5], kind: 'extrude' }
  const box = { anchor: 9, events: [9], kind: 'box' }
  assert.equal(sketchOfChapter(extrude, [used, loose])?.sequence, 3)
  assert.equal(sketchOfChapter(box, [used, loose]), undefined)
  assert.deepEqual(looseSketches([used, loose]).map((s) => s.sequence), [7])
})

test('a stand-alone sketch shows until hidden; a used one is hidden until shown', async () => {
  // As CAD views do: the profile a feature consumed is not drawn over the
  // solid it became, unless asked for.
  const { sketchShown, finishedSketchId } = await lib()
  const loose = sketch({ sequence: 7 })
  const used = sketch({ sequence: 3, used_by: [4] })
  assert.equal(sketchShown(loose, new Set()), true)
  assert.equal(sketchShown(loose, new Set([finishedSketchId(7)])), false)
  assert.equal(sketchShown(used, new Set()), false)
  assert.equal(sketchShown(used, new Set([finishedSketchId(3)])), true)
})

test('a finished sketch lies on its own plane, and its id tells its step', async () => {
  const { sketchPlaneOf, finishedSketchId, sequenceOfSketchId } = await lib()
  assert.equal(sketchPlaneOf(sketch()), 'xy')
  assert.equal(sketchPlaneOf(sketch({ u_axis: [1, 0, 0], v_axis: [0, 0, 1] })), 'xz')
  const face = sketch({ origin: [0, 0, 10], u_axis: [0, 1, 0], v_axis: [-1, 0, 0] })
  assert.deepEqual(sketchPlaneOf(face), { origin: [0, 0, 10], u_axis: [0, 1, 0], v_axis: [-1, 0, 0] })
  assert.equal(sequenceOfSketchId(finishedSketchId(12)), 12)
  assert.equal(sequenceOfSketchId('a-legacy-session-uuid'), null)
})

test('what a finished sketch draws is the shapes the sketch tool drew', async () => {
  const { sketchPaths } = await lib()
  const paths = sketchPaths(sketch())
  assert.equal(paths.length, 4)
  assert.deepEqual(paths[0].pts, [[-25, -16.5], [25, -16.5]])
  assert.deepEqual(sketchPaths(sketch({ summary: null })), [])
})

test('a sketch step\'s picture is the sketch itself, fitted to the tile, y up', async () => {
  // The history pictured a sketch step with a render of the part, which
  // has nothing of a sketch in it (it failed: "no picture").
  const { sketchThumb } = await lib()
  const lines = sketchThumb(sketch(), 44, 4)
  assert.equal(lines.length, 4)
  const pts = lines.flatMap((l) => l.points)
  for (const [x, y] of pts) {
    assert.ok(x >= 4 - 1e-9 && x <= 40 + 1e-9 && y >= 4 - 1e-9 && y <= 40 + 1e-9, `${x},${y} inside the tile`)
  }
  // 50 wide x 33 high: the width fills the tile, the height is centred.
  const [x0, y0] = lines[0].points[0] // the bottom-left corner (-25, -16.5)
  assert.ok(Math.abs(x0 - 4) < 1e-9, `left edge at the padding: ${x0}`)
  assert.ok(Math.abs(y0 - (22 + ((33 / 50) * 36) / 2)) < 1e-9, `bottom edge, centred, y up: ${y0}`)
  assert.deepEqual(sketchThumb(sketch({ summary: null }), 44, 4), [])
})

// Disconnection gate: the browser, the view and the history must read it.
test('the browser and the view read the finished sketches', () => {
  const tree = src('components/panels/ChapterList.tsx')
  assert.match(tree, /useFinishedSketches\(/, 'the tree reads the list')
  assert.match(tree, /sketchOfChapter\(/, 'a feature holds its sketch')
  assert.match(tree, /looseSketches\(/, 'stand-alone sketches are listed')
  assert.match(tree, /onDoubleClick/, 'a sketch row opens on double-click')
  const view = src('components/viewport/FinishedSketches.tsx')
  assert.match(view, /sketchPaths\(/, 'the view draws them')
  assert.match(src('components/viewport/CADViewport.tsx'), /<FinishedSketches\b/, 'the view mounts it')
  const strip = src('components/panels/FilmStrip.tsx')
  assert.match(strip, /sketchThumb\(/, 'a sketch step shows the sketch')
  assert.match(strip, /onDoubleClick/, 'a sketch step opens on double-click')
})

test('a history step\'s menu speaks a person\'s words: Edit sketch, copy details, remove steps', () => {
  // Sketch audit item 6: the menu read "id · 140a9e6e…", "kind ·
  // sketch_create", "json · full event" -- a developer's, with no Edit.
  const menu = src('components/panels/Timeline.tsx')
  const body = menu.slice(menu.indexOf('function EventContextMenu('))
  assert.match(body, />\s*Edit sketch\s*</, 'a sketch step offers Edit sketch')
  assert.match(body, /Copy step details/, 'one plain item copies the details for a report')
  for (const jargon of ['id ·', 'kind ·', 'json ·', 'rewind to here', 'delete from here']) {
    assert.ok(!body.includes(jargon), `no "${jargon}" in the menu`)
  }
  assert.match(menu, /onEditSketch=/, 'the strip wires the action')
})

test('a feature built from a sketch shows it: its row starts open once the sketch is known', () => {
  // Varun 2026-12-14: "when I delete a extrusion, only then sketch shows ...
  // every extrusion should show the sketch that caused it ... within it".
  const tree = src('components/panels/ChapterList.tsx')
  assert.match(tree, /folded === null \? sketch !== undefined : !folded/, 'open by default while it holds a sketch; the person\'s fold wins')
  assert.match(tree, /partLabel\(g\.part, g\.features, /, 'parts are numbered in tree order')
})
