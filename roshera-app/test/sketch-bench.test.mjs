// The sketch workbench's drawing logic (Varun 2026-11-14: "the sketching is
// severely underworked ... nothing compared to how state of art works").
// Every tool builds REAL sketch geometry -- shared corner points, lines
// between them, the constraints a CAD sketcher adds as you draw -- so the
// sketch can be dimensioned and edited afterwards, not a frozen outline.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const lib = () => import('../src/lib/sketch-bench.ts')
const near = (a, b, eps = 1e-9) => Math.abs(a - b) < eps
const count = (plan, op) => plan.filter((o) => o.op === op).length
const kinds = (plan) => plan.filter((o) => o.op === 'constrain').map((o) => o.kind)

test('a rectangle is four shared corners, four lines, held square', async () => {
  const { planShape } = await lib()
  const plan = planShape('rectangle', [{ at: [0, 0] }, { at: [10, 5] }])
  assert.equal(count(plan, 'point'), 4)
  assert.equal(count(plan, 'line'), 4)
  assert.deepEqual(kinds(plan).sort(), ['Horizontal', 'Horizontal', 'Vertical', 'Vertical'])
  // Each line runs between two of the rectangle's own corners.
  const corners = new Set(plan.filter((o) => o.op === 'point').map((o) => o.key))
  for (const l of plan.filter((o) => o.op === 'line')) assert.ok(corners.has(l.a) && corners.has(l.b))
})

test('a rectangle with no width draws nothing', async () => {
  const { planShape } = await lib()
  assert.deepEqual(planShape('rectangle', [{ at: [0, 0] }, { at: [0, 5] }]), [])
})

test('a centre rectangle is symmetric about its first click', async () => {
  const { planShape } = await lib()
  const pts = planShape('center-rectangle', [{ at: [5, 5] }, { at: [8, 7] }]).filter((o) => o.op === 'point').map((o) => o.at)
  const xs = pts.map((p) => p[0]).sort((a, b) => a - b)
  const ys = pts.map((p) => p[1]).sort((a, b) => a - b)
  assert.deepEqual([xs[0], xs[3], ys[0], ys[3]], [2, 8, 3, 7])
})

test('a nearly level line is drawn level and constrained Horizontal', async () => {
  const { planShape } = await lib()
  const plan = planShape('line', [{ at: [0, 0] }, { at: [10, 0.1] }])
  const b = plan.filter((o) => o.op === 'point')[1]
  assert.equal(b.at[1], 0)
  assert.deepEqual(kinds(plan), ['Horizontal'])
})

test('a line from an existing point reuses it -- the chain stays joined', async () => {
  const { planShape } = await lib()
  const plan = planShape('line', [{ at: [0, 0], pointId: 'p-old' }, { at: [3, 4] }])
  assert.equal(count(plan, 'point'), 1)
  const line = plan.find((o) => o.op === 'line')
  assert.equal(line.a, 'id:p-old')
})

test('a centre line is construction geometry', async () => {
  const { planShape } = await lib()
  const line = planShape('centerline', [{ at: [0, 0] }, { at: [3, 4] }]).find((o) => o.op === 'line')
  assert.equal(line.construction, true)
})

test('a polygon has equal sides on its circle', async () => {
  const { planShape } = await lib()
  const plan = planShape('polygon', [{ at: [0, 0] }, { at: [10, 0] }], { sides: 6 })
  assert.equal(count(plan, 'point'), 6)
  assert.equal(count(plan, 'line'), 6)
  assert.equal(kinds(plan).filter((k) => k === 'Equal').length, 5)
  for (const p of plan.filter((o) => o.op === 'point')) assert.ok(near(Math.hypot(p.at[0], p.at[1]), 10))
})

test('an arc through three points has the circle they lie on, and runs start -> end through the middle', async () => {
  const { arcThrough } = await lib()
  const a = arcThrough([1, 0], [0, 1], [-1, 0])
  assert.ok(near(a.c[0], 0) && near(a.c[1], 0) && near(a.r, 1))
  assert.ok(near(a.start, 0) && near(a.end, Math.PI))
  // The same ends, but passing below: the sweep is the other way round.
  const b = arcThrough([1, 0], [0, -1], [-1, 0])
  assert.ok(near(b.start, Math.PI) && near(b.end, 2 * Math.PI))
  assert.equal(arcThrough([0, 0], [1, 1], [2, 2]), null, 'collinear points have no arc')
})

test('a slot is two lines and two half-circle ends', async () => {
  const { planShape } = await lib()
  const plan = planShape('slot', [{ at: [0, 0] }, { at: [10, 0] }, { at: [5, 2] }])
  assert.equal(count(plan, 'line'), 2)
  const arcs = plan.filter((o) => o.op === 'arc')
  assert.equal(arcs.length, 2)
  for (const a of arcs) {
    assert.ok(near(a.r, 2))
    assert.ok(near(((a.end - a.start) + 2 * Math.PI) % (2 * Math.PI), Math.PI))
  }
})

test('a spline is built on its own control points', async () => {
  const { planShape } = await lib()
  const plan = planShape('spline', [{ at: [0, 0] }, { at: [5, 5] }, { at: [10, 0] }, { at: [15, 5] }])
  assert.equal(count(plan, 'point'), 4)
  const s = plan.find((o) => o.op === 'spline')
  assert.equal(s.points.length, 4)
  assert.equal(s.degree, 3)
})

test('snapping prefers an end point over the grid, within reach', async () => {
  const { snap } = await lib()
  const targets = [{ at: [10, 10], kind: 'endpoint', pointId: 'p1' }]
  const s = snap([10.3, 9.8], targets, { reach: 0.5, grid: 1 })
  assert.equal(s.kind, 'endpoint')
  assert.equal(s.pointId, 'p1')
  assert.deepEqual(snap([3.4, 7.6], targets, { reach: 0.5, grid: 1 }).at, [3, 8])
  assert.deepEqual(snap([3.4, 7.6], targets, { reach: 0.5, grid: 0 }).at, [3.4, 7.6])
})

test('every entity has a drawn path; a click picks the nearest within reach', async () => {
  const { entityPaths, pickEntity } = await lib()
  const summary = {
    id: 's', constraint_count: 0, splines: [], ellipses: [], polylines: [], rectangles: [],
    points: [{ id: 'a', x: 0, y: 0, is_fixed: false, is_construction: false }],
    lines: [{ id: 'l', is_construction: false, geometry: { Segment: { start: { x: 0, y: 0 }, end: { x: 10, y: 0 } } } }],
    circles: [{ id: 'c', cx: 20, cy: 0, radius: 2, is_construction: true }],
    arcs: [{ id: 'r', cx: 0, cy: 20, radius: 3, start_angle: 0, end_angle: Math.PI, ccw: true, is_construction: false }],
  }
  const paths = entityPaths(summary)
  assert.deepEqual(paths.map((p) => Object.keys(p.ref)[0]).sort(), ['Arc', 'Circle', 'Line'])
  const circle = paths.find((p) => 'Circle' in p.ref)
  assert.equal(circle.construction, true)
  assert.ok(near(Math.hypot(circle.pts[0][0] - 20, circle.pts[0][1]), 2, 1e-6))
  assert.deepEqual(pickEntity([5, 0.2], paths, summary, 0.5), { Line: 'l' })
  assert.deepEqual(pickEntity([0.1, 0.1], paths, summary, 0.5), { Point: 'a' }, 'a point wins over the line it ends')
  assert.equal(pickEntity([5, 4], paths, summary, 0.5), null)
})

test('a plan draws as paths -- what the rubber band and the not-yet-confirmed shape show', async () => {
  const { planShape, planPaths } = await lib()
  const rect = planPaths(planShape('rectangle', [{ at: [0, 0] }, { at: [4, 2] }]), new Map())
  assert.equal(rect.length, 4, 'four sides')
  // A line from an existing point draws from where that point is.
  const known = new Map([['p-old', [1, 1]]])
  const line = planPaths(planShape('line', [{ at: [1, 1], pointId: 'p-old' }, { at: [5, 1] }]), known)
  assert.deepEqual(line[0], [[1, 1], [5, 1]])
  const circle = planPaths(planShape('circle', [{ at: [0, 0] }, { at: [3, 0] }]), new Map())
  assert.ok(circle[0].length > 16)
})

test('the freedom chip reads the solver verdict, not the raw count', async () => {
  const { freedomLabel } = await lib()
  assert.deepEqual(freedomLabel({ total_free_dofs: 11, status: { kind: 'under_constrained', dofs: 7 } }, false), { text: '7 free', tone: 'free' })
  assert.deepEqual(freedomLabel({ total_free_dofs: 4, status: { kind: 'fully_constrained' } }, false), { text: 'Fully defined', tone: 'done' })
  assert.deepEqual(freedomLabel({ total_free_dofs: 4, status: { kind: 'over_constrained', conflicting_constraints: 2 } }, false), { text: '2 conflicting', tone: 'conflict' })
  assert.equal(freedomLabel({ total_free_dofs: 0, status: { kind: 'fully_constrained' } }, true), null, 'an empty sketch says nothing')
})

// ── Slice 2: constraints, dimensions, crossings, modify ─────────────────
const seg = (id, x0, y0, x1, y1, construction = false) => ({ id, is_construction: construction, geometry: { Segment: { start: { x: x0, y: y0 }, end: { x: x1, y: y1 } } } })
const sk = (o) => ({ id: 's', constraint_count: 0, points: [], lines: [], circles: [], arcs: [], splines: [], ellipses: [], polylines: [], rectangles: [], ...o })

test('the constraints offered fit what is selected', async () => {
  const { constraintsFor } = await lib()
  const kinds = (sel) => constraintsFor(sel).map((c) => c.kind)
  assert.deepEqual(kinds([{ Line: 'a' }]), ['Horizontal', 'Vertical'])
  assert.deepEqual(kinds([{ Line: 'a' }, { Line: 'b' }]), ['Parallel', 'Perpendicular', 'Equal'])
  assert.deepEqual(kinds([{ Point: 'p' }, { Point: 'q' }]), ['Coincident'])
  assert.deepEqual(kinds([{ Point: 'p' }, { Line: 'a' }]), ['PointOnCurve', 'Midpoint'])
  assert.deepEqual(kinds([{ Line: 'a' }, { Circle: 'c' }]), ['Tangent'])
  assert.deepEqual(kinds([{ Circle: 'c' }, { Arc: 'r' }]), ['Concentric', 'Equal', 'Tangent'])
  assert.deepEqual(kinds([{ Point: 'p' }, { Point: 'q' }, { Line: 'a' }]), ['Symmetric'])
  assert.deepEqual(kinds([]), [])
  // The point always goes first where the solver expects it.
  assert.deepEqual(constraintsFor([{ Line: 'a' }, { Point: 'p' }])[0].entities, [{ Point: 'p' }, { Line: 'a' }])
})

test('smart dimension measures what is selected, at its current size', async () => {
  const { dimensionFor } = await lib()
  const s = sk({
    points: [
      { id: 'p', x: 0, y: 0, is_fixed: false, is_construction: false },
      { id: 'q', x: 3, y: 4, is_fixed: false, is_construction: false },
    ],
    lines: [{ ...seg('a', 0, 0, 3, 4), endpoints: undefined }, seg('b', 0, 0, 10, 0)],
    circles: [{ id: 'c', cx: 0, cy: 0, radius: 2.5, is_construction: false }],
    arcs: [{ id: 'r', cx: 0, cy: 0, radius: 4, start_angle: 0, end_angle: 1, ccw: true, is_construction: false }],
  })
  const d1 = dimensionFor([{ Line: 'b' }], s)
  assert.equal(d1.kind, 'Length')
  assert.equal(d1.value, 10)
  assert.deepEqual(dimensionFor([{ Circle: 'c' }], s), { kind: 'Diameter', entities: [{ Circle: 'c' }], value: 5, unit: 'mm' })
  assert.equal(dimensionFor([{ Arc: 'r' }], s).kind, 'Radius')
  assert.equal(dimensionFor([{ Point: 'p' }, { Point: 'q' }], s).value, 5)
  const ang = dimensionFor([{ Line: 'a' }, { Line: 'b' }], s)
  assert.equal(ang.kind, 'Angle')
  assert.equal(ang.unit, 'deg')
  assert.ok(Math.abs(ang.value - 53.130102) < 1e-4)
  assert.equal(dimensionFor([{ Circle: 'c' }, { Line: 'b' }, { Point: 'p' }], s), null)
})

test('crossings are found; touching at a shared end is not a crossing; overlaps are flagged', async () => {
  const { crossings, overlaps } = await lib()
  const s = sk({
    lines: [seg('a', 0, 0, 10, 0), seg('b', 5, -5, 5, 5), seg('c', 10, 0, 10, 8), seg('d', 2, 0, 6, 0)],
    circles: [{ id: 'k', cx: 20, cy: 0, radius: 3, is_construction: false }],
  })
  const xs = crossings(s).map((p) => p.at.map((v) => Math.round(v * 1000) / 1000))
  assert.ok(xs.some(([x, y]) => x === 5 && y === 0), JSON.stringify(xs))
  assert.ok(!xs.some(([x, y]) => x === 10 && y === 0), 'a corner is not a crossing')
  const ov = overlaps(s)
  assert.equal(ov.length, 1)
  assert.deepEqual(ov[0].map((r) => Object.values(r)[0]).sort(), ['a', 'd'])
})

test('extend runs a line end forward to the nearest curve it meets', async () => {
  const { extendBoundary } = await lib()
  const s = sk({ lines: [seg('a', 0, 0, 4, 0), seg('w1', 6, -5, 6, 5), seg('w2', 9, -5, 9, 5), seg('back', -3, -5, -3, 5)] })
  assert.deepEqual(extendBoundary('a', 'end', s), { Line: 'w1' })
  assert.deepEqual(extendBoundary('a', 'start', s), { Line: 'back' })
  assert.equal(extendBoundary('w1', 'end', s), null)
})

test('a corner is a point where exactly two lines meet', async () => {
  const { isCorner } = await lib()
  const s = sk({
    points: [{ id: 'p', x: 0, y: 0, is_fixed: false, is_construction: false }, { id: 'q', x: 9, y: 9, is_fixed: false, is_construction: false }],
    lines: [{ ...seg('a', 0, 0, 5, 0), endpoints: ['p', 'x'] }, { ...seg('b', 0, 0, 0, 5), endpoints: ['y', 'p'] }],
  })
  assert.equal(isCorner('p', s), true)
  assert.equal(isCorner('q', s), false)
})

test('arcs are built on their end points, so they join what shares them', async () => {
  const { planShape } = await lib()
  const arc = planShape('arc3', [{ at: [1, 0] }, { at: [-1, 0] }, { at: [0, 1] }])
  const a = arc.find((o) => o.op === 'arc')
  const pts = new Map(arc.filter((o) => o.op === 'point').map((o) => [o.key, o.at]))
  assert.ok(pts.has(a.a) && pts.has(a.b), 'both ends are points of the plan')
  // A slot's ends ARE its sides' end points: 4 points in all.
  const slot = planShape('slot', [{ at: [0, 0] }, { at: [10, 0] }, { at: [5, 2] }])
  assert.equal(slot.filter((o) => o.op === 'point').length, 4)
  const lineEnds = new Set(slot.filter((o) => o.op === 'line').flatMap((o) => [o.a, o.b]))
  for (const ar of slot.filter((o) => o.op === 'arc')) assert.ok(lineEnds.has(ar.a) && lineEnds.has(ar.b))
})

test('construction geometry is never an overlap or a crossing (it forms no profile)', async () => {
  const { crossings, overlaps } = await lib()
  const s = sk({ lines: [seg('a', 0, 0, 10, 0), seg('g', 2, 0, 6, 0, true), seg('v', 5, -5, 5, 5, true)] })
  assert.equal(overlaps(s).length, 0)
  assert.equal(crossings(s).length, 0)
})

test('a constraint that only touches construction geometry is not marked on the sketch', async () => {
  const { showsMark } = await lib()
  const s = sk({ lines: [seg('a', 0, 0, 10, 0), seg('g', 0, 0, 0, 10, true)], points: [{ id: 'p', x: 0, y: 0, is_fixed: false, is_construction: false }] })
  assert.equal(showsMark([{ Line: 'g' }], s), false)
  assert.equal(showsMark([{ Line: 'a' }, { Line: 'g' }], s), true)
  assert.equal(showsMark([{ Point: 'p' }], s), true)
})

test('a spline shows its control polygon -- the points you drag to reshape it', async () => {
  const { controlPolygons } = await lib()
  const s = sk({ splines: [{ id: 'sp', degree: 3, control_points: [[0, 0], [5, 5], [10, 0], [15, 5]], knots: [0, 0, 0, 0, 1, 1, 1, 1], weights: null, is_construction: false }] })
  assert.deepEqual(controlPolygons(s), [[[0, 0], [5, 5], [10, 0], [15, 5]]])
})

test('where a spline crosses a line is marked too', async () => {
  const { crossings } = await lib()
  const s = sk({
    lines: [seg('v', 0, -10, 0, 10)],
    splines: [{ id: 'sp', degree: 3, control_points: [[-10, -4], [-3, 4], [3, -4], [10, 4]], knots: [0, 0, 0, 0, 1, 1, 1, 1], weights: null, is_construction: false }],
  })
  const xs = crossings(s)
  assert.equal(xs.length, 1, JSON.stringify(xs))
  assert.ok(Math.hypot(xs[0].at[0], xs[0].at[1]) < 1e-3, JSON.stringify(xs[0].at))
})

test('a drag the kernel held back says so, and a drag that moved says nothing', async () => {
  // The kernel writes only solutions (2026-12-13): a drag that would break
  // one of the sketch's own constraints leaves the sketch as it was, and
  // the user is told why the point snapped back.
  const { dragHeldBackNote } = await lib()
  assert.equal(dragHeldBackNote({ applied: true, violations: [] }), null)
  assert.equal(dragHeldBackNote({ violations: [] }), null, 'an older server never held anything back')
  assert.match(dragHeldBackNote({ applied: false, violations: [['c1', 2.5]] }), /break a constraint, so the sketch stops at the last place it could hold/)
  assert.match(dragHeldBackNote({ applied: false, violations: [['c1', 1], ['c2', 1]] }), /break 2 constraints/)
})

test('a live drag sends only the newest cursor position while the server is busy', async () => {
  // A drag shows the sketch following the mouse: each move asks the solver
  // again. The mouse moves faster than the solver answers, so one request
  // is on the wire at a time and positions that queued behind it are
  // replaced by the newest -- the sketch never replays a stale path.
  const { latestWins } = await lib()
  const sent = []
  const gates = []
  const pump = latestWins((v) => {
    sent.push(v)
    return new Promise((resolve) => gates.push(resolve))
  })
  pump.push(1)
  pump.push(2)
  pump.push(3)
  assert.deepEqual(sent, [1], 'one request at a time')
  gates.shift()()
  await new Promise((r) => setTimeout(r, 0))
  assert.deepEqual(sent, [1, 3], 'the newest queued position goes next; 2 was stale')
  gates.shift()()
  await pump.settle()
  assert.deepEqual(sent, [1, 3], 'nothing queued, nothing more sent')
})

test('a live drag keeps going after a frame the sketch could not take, and settles when it is done', async () => {
  const { latestWins } = await lib()
  const sent = []
  const pump = latestWins(async (v) => {
    sent.push(v)
    if (v === 1) throw new Error('held back')
  })
  pump.push(1)
  await pump.settle()
  pump.push(2)
  await pump.settle()
  assert.deepEqual(sent, [1, 2])
  await pump.settle()
})

test('a dragged point does not snap the cursor onto itself, but other points still catch it', async () => {
  // The sketch redraws during a drag, so the dragged point sits where the
  // last answer put it -- just behind the cursor. Snapping onto it would
  // hold the cursor there and the point would stall on a slow drag.
  const { snapWhileDragging } = await lib()
  const targets = [
    { at: [0.1, 0], kind: 'endpoint', pointId: 'p' },
    { at: [5, 5], kind: 'endpoint', pointId: 'q' },
  ]
  const free = snapWhileDragging([0, 0], targets, 'p', { reach: 1, grid: 0 })
  assert.deepEqual(free.at, [0, 0])
  assert.equal(free.kind, 'none')
  const caught = snapWhileDragging([5.2, 5], targets, 'p', { reach: 1, grid: 0 })
  assert.equal(caught.pointId, 'q')
})

test('the sketch canvas drives the live drag: moves while the button is down, lands on release', async () => {
  // Wiring, not logic: the pump and the drag snapping are only worth
  // having if the canvas and the store call them.
  const { readFileSync } = await import('node:fs')
  const read = (rel) => readFileSync(new URL(`../src/${rel}`, import.meta.url), 'utf8')
  const canvas = read('components/viewport/SketchBenchCanvas.tsx')
  assert.match(canvas, /\.dragMove\(/, 'moves go to the solver while the button is down')
  assert.match(canvas, /\.dragEnd\(/, 'the release lands the drag')
  assert.match(canvas, /snapWhileDragging\(/, 'a dragged point does not snap onto itself')
  const store = read('stores/sketch-bench-store.ts')
  assert.match(store, /latestWins\(dragFrame, DRAG_FRAME_MS\)/, 'one frame on the wire, newest next, at a capped rate')
  // One request per frame: the drag answers with the sketch it moved.
  const frame = store.slice(store.indexOf('const dragFrame'), store.indexOf('/** Run one sketch op'))
  assert.match(frame, /with_summary: true/)
  assert.doesNotMatch(frame, /csketchApi\.get\(/, 'no second request to read the sketch back')
})

test('a live drag sends at most one frame per interval, however fast the server answers', async () => {
  // The pump would otherwise send as fast as answers come back -- tens a
  // second on a local server -- and spend the request budget in seconds.
  const { latestWins } = await lib()
  const at = []
  const pump = latestWins(async () => {
    at.push(performance.now())
  }, 40)
  pump.push(1)
  await new Promise((r) => setTimeout(r, 0))
  pump.push(2)
  await pump.settle()
  assert.equal(at.length, 2)
  assert.ok(at[1] - at[0] >= 35, `second frame ${at[1] - at[0]} ms after the first`)
})

test('a document switch closes the sketch tool -- the sketch was the other document\'s', async () => {
  // Sketch audit item 18 (2026-12-14): the tool stayed open on the old
  // document's sketch after a switch, and every call it made then failed
  // (reads 400, Apply 422). The server drops the sketch on a switch.
  const { readFileSync } = await import('node:fs')
  const store = readFileSync(new URL('../src/stores/sketch-bench-store.ts', import.meta.url), 'utf8')
  const hook = store.slice(store.indexOf('onDocumentChange('))
  assert.ok(store.includes('onDocumentChange('), 'the store hears document changes')
  assert.match(hook.slice(0, 400), /'switched'[\s\S]*\.close\(\)/, 'a switch closes the tool')
})

test('hovering shows what a click would pick -- with a tool that picks, not while drawing', async () => {
  // Varun 2026-12-14: "I am unable to select a particular part of sketch
  // since it doesnt highlight when hovering".
  const { hoverPick, entityPaths } = await lib()
  const s = {
    id: 's', points: [{ id: 'a', x: 0, y: 0, is_fixed: false }, { id: 'b', x: 10, y: 0, is_fixed: false }],
    lines: [{ id: 'l', geometry: { Segment: { start: { x: 0, y: 0 }, end: { x: 10, y: 0 } } }, is_construction: false }],
    circles: [], splines: [], arcs: [], rectangles: [], ellipses: [], polylines: [], constraint_count: 0,
  }
  const paths = entityPaths(s)
  assert.deepEqual(hoverPick('select', [5, 0.2], paths, s, 0.5), { Line: 'l' })
  assert.deepEqual(hoverPick('select', [10.1, 0], paths, s, 0.5), { Point: 'b' }, 'a point before the line it ends')
  assert.deepEqual(hoverPick('dimension', [5, 0.2], paths, s, 0.5), { Line: 'l' })
  assert.deepEqual(hoverPick('trim', [5, 0.2], paths, s, 0.5), { Line: 'l' })
  assert.equal(hoverPick('line', [5, 0.2], paths, s, 0.5), null, 'drawing: the snap marker says it')
  assert.equal(hoverPick('select', [5, 3], paths, s, 0.5), null, 'nothing in reach')
})

test('a sketch is looked at straight on: the view faces its plane', async () => {
  // Varun 2026-12-14: "why do I see the 3rd dimension when I am looking at a
  // 2d plane?" -- the sketch opened in a perspective view, and a reopened
  // sketch did not turn the camera at all.
  const { sketchViewOf } = await lib()
  assert.deepEqual(sketchViewOf('xy'), { preset: 'top' })
  assert.deepEqual(sketchViewOf('xz'), { preset: 'front' })
  assert.deepEqual(sketchViewOf('yz'), { preset: 'right' })
  // A face's frame: look along its normal (u x v), its v up.
  assert.deepEqual(sketchViewOf({ origin: [0, 0, 10], u_axis: [0, 1, 0], v_axis: [-1, 0, 0] }), {
    direction: [0, 0, 1],
    up: [-1, 0, 0],
  })
})

test('opening a sketch turns the view flat and straight on; closing gives the old projection back', async () => {
  const { readFileSync } = await import('node:fs')
  const store = readFileSync(new URL('../src/stores/sketch-bench-store.ts', import.meta.url), 'utf8')
  assert.match(store, /useSketchBench\.subscribe\(/, 'the store watches its own open and close')
  assert.match(store, /setCameraProjection\('orthographic'\)/, 'a sketch is drawn in an orthographic view')
  assert.match(store, /sketchViewOf\(/, 'and faces its plane')
})

test('New sketch shows the three origin planes in the view: hover tints one, a click starts the sketch on it', async () => {
  // Varun 2026-12-14: "when selecting xy, yz, or xz, there should be small
  // planes highlighted which should show plane when hovered ... and user
  // must be able to select the plane through clicking".
  const { readFileSync } = await import('node:fs')
  const read = (rel) => readFileSync(new URL(`../src/${rel}`, import.meta.url), 'utf8')
  const planes = read('components/viewport/OriginPlanes.tsx')
  assert.match(planes, /useToolStore\(\(s\) => s\.id\) === 'new-sketch'/, 'shown only while New sketch is open')
  assert.match(planes, /onPointerOver/, 'hover is seen')
  assert.match(planes, /setText\('plane'/, 'a click sets the plane')
  assert.match(planes, /commitTool\(\)/, 'and starts the sketch')
  assert.match(planes, /intersections\[0\]/, 'only the nearest thing under the cursor -- a part face in front still gets the click')
  assert.match(read('components/viewport/CADViewport.tsx'), /<OriginPlanes\b/, 'the view mounts it')
})

// Varun 2026-12-14: "the mouse snaps to grid ... the location of mouse is
// clear ... along with local snapping". Ours snapped to a 1 mm grid -- a
// fraction of a pixel at a normal zoom, so it read as no snapping -- and the
// snap marker was a 0.8 mm ring that a grid snap did not even draw.
test('the sketch snaps to the grid lines on screen, at every zoom', async () => {
  const { sketchSnapStep } = await lib()
  assert.equal(sketchSnapStep(100, true), 10, 'the minor step of the visible grid')
  assert.equal(sketchSnapStep(1000, true), 100)
  assert.equal(sketchSnapStep(30, true), 2)
  assert.equal(sketchSnapStep(100, false), 0, 'grid snapping off')
})

test('the origin and the two axes catch the cursor', async () => {
  const { snap } = await lib()
  const o = snap([0.3, -0.2], [], { reach: 0.5, grid: 1, axes: true })
  assert.deepEqual(o.at, [0, 0])
  assert.equal(o.kind, 'origin')
  const x = snap([7.4, 0.3], [], { reach: 0.5, grid: 1, axes: true })
  assert.deepEqual(x.at, [7, 0], 'on the X axis, at a grid step along it')
  assert.equal(x.kind, 'axis')
  const y = snap([-0.2, 12.6], [], { reach: 0.5, grid: 1, axes: true })
  assert.deepEqual(y.at, [0, 13])
  assert.equal(y.kind, 'axis')
  // A sketch point near the axis still wins.
  const p = snap([4.1, 0.2], [{ at: [4, 0.3], kind: 'endpoint', pointId: 'p' }], { reach: 0.5, grid: 1, axes: true })
  assert.equal(p.kind, 'endpoint')
  // Without axes, the grid.
  assert.equal(snap([7.4, 0.3], [], { reach: 0.5, grid: 1 }).kind, 'grid')
})

test('each kind of snap has its own marker', async () => {
  const { snapGlyph } = await lib()
  const shapes = ['endpoint', 'midpoint', 'center', 'origin', 'axis', 'grid'].map((k) => JSON.stringify(snapGlyph(k, [0, 0], 1)))
  assert.equal(new Set(shapes).size, shapes.length, 'no two kinds look the same')
  assert.deepEqual(snapGlyph('none', [0, 0], 1), [], 'a free cursor has no marker')
  // The marker is as big as asked (the caller passes a few pixels' worth).
  const pts = snapGlyph('endpoint', [10, 10], 2).flat()
  const span = Math.max(...pts.map((p) => p[0])) - Math.min(...pts.map((p) => p[0]))
  assert.ok(span >= 3.9 && span <= 4.1, `square spans 2 r: ${span}`)
})

// 2026-12-14, measured: drawing a line cost ~100 ms a mouse move. drei's
// <Line> disposes its MATERIAL whenever its points change; the dashed rubber
// band was the only dashed line, so its shader was deleted and compiled again
// every frame. The sketch draws its lines with LiveLine, which keeps the
// material and frees only the old geometry.
test('the sketch canvas draws with LiveLine, which keeps its material when the points move', async () => {
  const { readFileSync } = await import('node:fs')
  const read = (p) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8')
  const canvas = read('components/viewport/SketchBenchCanvas.tsx')
  assert.doesNotMatch(canvas, /import \{[^}]*\bLine\b[^}]*\} from '@react-three\/drei'/, "no drei <Line> in the sketch canvas")
  assert.match(canvas, /<LiveLine\b/)
  const live = read('components/viewport/LiveLine.tsx')
  assert.match(live, /useMemo\(\(\) => new LineMaterial\(\{ dashed \}\), \[dashed\]\)/, 'the material changes only with dashing')
  assert.match(live, /useEffect\(\(\) => \(\) => line\.geometry\.dispose\(\), \[line\]\)/, 'new points free the old geometry only')
})

// Varun 2026-12-14: "the dimensions are visible even when one is drawing ...
// not only after its drawn". While a shape is being drawn its sizes show at
// the geometry, from the same clicks and cursor the preview is drawn from.
test('a line being drawn shows its length and angle', async () => {
  const { liveSizes } = await lib()
  const f = liveSizes('line', [{ at: [0, 0] }], { at: [30, 40] })
  const len = f.find((x) => x.key === 'length')
  const ang = f.find((x) => x.key === 'angle')
  assert.equal(len.value, 50)
  assert.equal(len.unit, 'mm')
  assert.deepEqual(len.at, [15, 20], 'at the middle of the line')
  assert.ok(Math.abs(ang.value - 53.1301) < 1e-3)
  assert.equal(ang.unit, 'deg')
  // Drawn level within a few degrees, so its length is the level one.
  const level = liveSizes('line', [{ at: [0, 0] }], { at: [20, 0.5] })
  assert.equal(level.find((x) => x.key === 'length').value, 20)
  assert.equal(level.find((x) => x.key === 'angle').value, 0)
})

test('a rectangle shows width and height, a centre rectangle its whole size', async () => {
  const { liveSizes } = await lib()
  const r = liveSizes('rectangle', [{ at: [0, 0] }], { at: [40, -25] })
  assert.equal(r.find((x) => x.key === 'width').value, 40)
  assert.equal(r.find((x) => x.key === 'height').value, 25)
  // On the edges at the cursor's side: the width on y = -25, the height on x = 40.
  assert.deepEqual(r.find((x) => x.key === 'width').at, [20, -25])
  assert.deepEqual(r.find((x) => x.key === 'height').at, [40, -12.5])
  const c = liveSizes('center-rectangle', [{ at: [10, 10] }], { at: [30, 20] })
  assert.equal(c.find((x) => x.key === 'width').value, 40)
  assert.equal(c.find((x) => x.key === 'height').value, 20)
})

test('a circle shows its diameter; arcs, a slot and a polygon their sizes', async () => {
  const { liveSizes } = await lib()
  const c = liveSizes('circle', [{ at: [5, 5] }], { at: [8, 9] })
  assert.deepEqual(c.map((x) => [x.key, x.value]), [['diameter', 10]])
  assert.equal(c[0].prefix, 'Ø')
  assert.deepEqual(liveSizes('polygon', [{ at: [0, 0] }], { at: [0, 12] }).map((x) => [x.key, x.value]), [['radius', 12]])
  assert.deepEqual(liveSizes('arc-center', [{ at: [0, 0] }], { at: [7, 0] }).map((x) => [x.key, x.value]), [['radius', 7]])
  assert.deepEqual(liveSizes('slot', [{ at: [0, 0] }], { at: [24, 0] }).map((x) => [x.key, x.value]), [['length', 24]])
  assert.deepEqual(liveSizes('slot', [{ at: [0, 0] }, { at: [24, 0] }], { at: [12, 4] }).map((x) => [x.key, x.value]), [['width', 8]])
})

test('before the first click the cursor shows where it is; other tools show nothing', async () => {
  const { liveSizes } = await lib()
  assert.deepEqual(liveSizes('line', [], { at: [3, -4] }).map((x) => [x.key, x.value]), [['x', 3], ['y', -4]])
  assert.deepEqual(liveSizes('select', [], { at: [3, -4] }), [])
  assert.deepEqual(liveSizes('trim', [], { at: [3, -4] }), [])
  assert.deepEqual(liveSizes('line', [{ at: [0, 0] }], null), [])
})

// Varun 2026-12-14: "the dimensions are editable even while drawing the
// circle or rectangle". A typed size locks that size; the cursor still gives
// the direction; Enter places the shape and the typed sizes stay on it as
// dimensions.
test('what can be typed at each stage of a shape', async () => {
  const { typeableSizes } = await lib()
  assert.deepEqual(typeableSizes('line', 1), ['length', 'angle'])
  assert.deepEqual(typeableSizes('rectangle', 1), ['width', 'height'])
  assert.deepEqual(typeableSizes('center-rectangle', 1), ['width', 'height'])
  assert.deepEqual(typeableSizes('circle', 1), ['diameter'])
  assert.deepEqual(typeableSizes('line', 0), [], 'nothing before the first click')
  assert.deepEqual(typeableSizes('select', 1), [])
})

test('typed sizes lock the shape; the cursor gives the direction', async () => {
  const { applyTyped } = await lib()
  const near = (a, b) => assert.ok(Math.abs(a[0] - b[0]) < 1e-9 && Math.abs(a[1] - b[1]) < 1e-9, `${a} vs ${b}`)
  // A line 40 long toward the cursor; then also at 90 degrees.
  near(applyTyped('line', [{ at: [0, 0] }], [3, 4], { length: 40 }).at, [24, 32])
  near(applyTyped('line', [{ at: [10, 0] }], [3, 4], { length: 40, angle: 90 }).at, [10, 40])
  // A rectangle 40 x 25, on the cursor's side of the first corner.
  near(applyTyped('rectangle', [{ at: [0, 0] }], [-3, 2], { width: 40, height: 25 }).at, [-40, 25])
  near(applyTyped('rectangle', [{ at: [0, 0] }], [-3, 2], { width: 40 }).at, [-40, 2], 'height still follows the cursor')
  near(applyTyped('center-rectangle', [{ at: [5, 5] }], [9, 1], { width: 40, height: 20 }).at, [25, -5])
  // A circle of diameter 30 toward the cursor.
  near(applyTyped('circle', [{ at: [0, 0] }], [0, 2], { diameter: 30 }).at, [0, 15])
  // A typed point is exact: never nudged level, never a snapped-to point.
  const typed = applyTyped('line', [{ at: [0, 0] }], [3, 0.1], { angle: 2 })
  assert.equal(typed.exact, true)
  assert.equal(typed.pointId, undefined)
  // Nothing typed: the cursor as it was.
  assert.deepEqual(applyTyped('line', [{ at: [0, 0] }], [3, 4], {}), { at: [3, 4] })
})

test('a typed line angle is kept, not nudged level', async () => {
  const { planShape } = await lib()
  const plan = planShape('line', [{ at: [0, 0] }, { at: [20, 0.7], exact: true }])
  const end = plan.filter((o) => o.op === 'point')[1]
  assert.deepEqual(end.at, [20, 0.7])
  assert.ok(!plan.some((o) => o.op === 'constrain'), 'no Horizontal added')
})

test('typed sizes become dimensions on the shape they placed', async () => {
  const { planShape, typedDimensions } = await lib()
  const line = planShape('line', [{ at: [0, 0] }, { at: [40, 0], exact: true }])
  const lkey = line.find((o) => o.op === 'line').key
  assert.deepEqual(typedDimensions('line', line, { length: 40 }), [{ kind: 'Length', ref: { Line: lkey }, value: 40 }])
  const rect = planShape('rectangle', [{ at: [0, 0] }, { at: [40, 25], exact: true }])
  const [l0, l1] = rect.filter((o) => o.op === 'line').map((o) => o.key)
  assert.deepEqual(typedDimensions('rectangle', rect, { width: 40, height: 25 }), [
    { kind: 'Length', ref: { Line: l0 }, value: 40 },
    { kind: 'Length', ref: { Line: l1 }, value: 25 },
  ])
  const circ = planShape('circle', [{ at: [0, 0] }, { at: [15, 0], exact: true }])
  const ckey = circ.find((o) => o.op === 'circle').key
  assert.deepEqual(typedDimensions('circle', circ, { diameter: 30 }), [{ kind: 'Diameter', ref: { Circle: ckey }, value: 30 }])
  assert.deepEqual(typedDimensions('line', line, {}), [], 'nothing typed, nothing added')
})

test('a typed line at exactly 0 or 90 degrees is held level or plumb', async () => {
  const { planShape } = await lib()
  const level = planShape('line', [{ at: [0, 0] }, { at: [20, 0], exact: true }])
  assert.ok(level.some((o) => o.op === 'constrain' && o.kind === 'Horizontal'))
  const plumb = planShape('line', [{ at: [3, 0] }, { at: [3, 15], exact: true }])
  assert.ok(plumb.some((o) => o.op === 'constrain' && o.kind === 'Vertical'))
})

test('a digit while a shape is drawn starts typing its first size not yet held; Tab opens it', async () => {
  const { typingStart } = await lib()
  const plain = { ctrlKey: false, metaKey: false, altKey: false }
  assert.deepEqual(typingStart({ key: '4', ...plain }, ['width', 'height'], {}), { key: 'width', text: '4' })
  assert.deepEqual(typingStart({ key: '2', ...plain }, ['width', 'height'], { width: 40 }), { key: 'height', text: '2' })
  assert.deepEqual(typingStart({ key: 'Tab', ...plain }, ['width', 'height'], { width: 40 }), { key: 'height', text: '' })
  assert.deepEqual(typingStart({ key: 'Tab', ...plain }, ['width', 'height'], { width: 40, height: 25 }), { key: 'width', text: '40' })
  assert.equal(typingStart({ key: 'l', ...plain }, ['width', 'height'], {}), null, 'a letter is still a tool key')
  assert.equal(typingStart({ key: '4', ...plain, ctrlKey: true }, ['width'], {}), null)
  assert.equal(typingStart({ key: '4', ...plain }, [], {}), null, 'no shape started: digits are not sizes')
})

test('the one key dispatcher hands size typing to the sketch', async () => {
  const { readFileSync } = await import('node:fs')
  const dispatcher = readFileSync(new URL('../src/lib/shortcuts.ts', import.meta.url), 'utf8')
  assert.match(dispatcher, /startTypingSize\(e\)/)
})

// Found live 2026-12-14: Tab then "25" typed fast placed a 5 mm height -- the
// "2" landed on the page between one size's box closing and the next one
// taking the focus. Every key while a size is open goes through one rule,
// wherever the focus is.
test('keys while a size is open: digits edit, Tab moves, Enter places, Esc stops', async () => {
  const { typedKey, parseTyped } = await lib()
  assert.deepEqual(typedKey('2', '', false), { kind: 'text', text: '2' })
  assert.deepEqual(typedKey('5', '2', false), { kind: 'text', text: '25' })
  assert.deepEqual(typedKey('.', '2', false), { kind: 'text', text: '2.' })
  assert.deepEqual(typedKey('Backspace', '25', false), { kind: 'text', text: '2' })
  assert.deepEqual(typedKey('Tab', '25', false), { kind: 'next', back: false })
  assert.deepEqual(typedKey('Tab', '25', true), { kind: 'next', back: true })
  assert.deepEqual(typedKey('Enter', '25', false), { kind: 'place' })
  assert.deepEqual(typedKey('Escape', '25', false), { kind: 'stop' })
  assert.equal(typedKey('l', '25', false), null, 'not a size key')
  assert.equal(parseTyped('width', '25'), 25)
  assert.equal(parseTyped('width', '2,5'), 2.5)
  assert.equal(parseTyped('width', '-3'), null, 'a size is above zero')
  assert.equal(parseTyped('angle', '-30'), -30)
  assert.equal(parseTyped('width', ''), null)
})

test('a size box never edits its own text: every key goes through the one rule', async () => {
  const { readFileSync } = await import('node:fs')
  const canvas = readFileSync(new URL('../src/components/viewport/SketchBenchCanvas.tsx', import.meta.url), 'utf8')
  const box = canvas.slice(canvas.indexOf('aria-label={`Type the ${f.key}`}'), canvas.indexOf('onKeyDown={onFieldKey}') + 30)
  assert.match(box, /readOnly/)
  assert.doesNotMatch(box, /onChange=/, 'the stale box text is never read')
  assert.match(canvas, /if \(!typeSizeKey\(e\.key, e\.shiftKey\)\) return/)
})

// Found live 2026-12-14: a 40 mm rectangle ran past the view and its height
// box sat off screen, behind the Blackboard -- typing still went to it, but
// you could not see what you typed. A size tag stays inside the visible part
// of the view.
test('a size tag stays in the visible part of the view', async () => {
  const { keepInView } = await lib()
  const view = { width: 1800, height: 700 }
  assert.deepEqual(keepInView([900, 300], view, { right: 440 }), [900, 300], 'inside: where it is')
  assert.deepEqual(keepInView([2100, 300], view, { right: 440 }), [1800 - 440 - 60, 300], 'past the right: beside the docked panel')
  assert.deepEqual(keepInView([-50, 900], view, { right: 0 }), [60, 700 - 30], 'past the left and the bottom')
  assert.deepEqual(keepInView([400, -20], view, { right: 0 }), [400, 30])
})

// Varun 2026-12-14: "the dimensioning should be done to be able to place the
// sketch properly ... What if I want to place a vertical line 10 mm from 0,0?"
// The origin is pickable by the dimension and select tools: the sketch's
// point at 0,0, made (and fixed there) the first time it is picked.
test('the origin point of a sketch: a point at 0,0, a fixed one first', async () => {
  const { originPointOf } = await lib()
  const s = (points) => ({ points, lines: [], circles: [], arcs: [] })
  assert.equal(originPointOf(s([{ id: 'a', x: 1, y: 0, is_fixed: false }])), null)
  assert.equal(originPointOf(s([{ id: 'a', x: 0, y: 0, is_fixed: false }])), 'a')
  assert.equal(originPointOf(s([{ id: 'a', x: 0, y: 0, is_fixed: false }, { id: 'b', x: 0, y: 1e-12, is_fixed: true }])), 'b')
})

test('a click on the origin picks it in the dimension and select tools', async () => {
  const { readFileSync } = await import('node:fs')
  const canvas = readFileSync(new URL('../src/components/viewport/SketchBenchCanvas.tsx', import.meta.url), 'utf8')
  assert.match(canvas, /bench\.pickOrigin\(/)
  const store = readFileSync(new URL('../src/stores/sketch-bench-store.ts', import.meta.url), 'utf8')
  assert.match(store, /pickOrigin: async \(additive\)/)
  assert.match(store, /\{ XCoordinate: 0 \}, \{ YCoordinate: 0 \}/, 'made at the origin, it is fixed there')
})
