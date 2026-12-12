// Run: node --experimental-strip-types --test test/dimension-draw.test.mjs
//
// U4 dimensioning (Varun 2026-12-11: "the dimensioning lines look amazing
// ... ours look really bad"). A sketch dimension was a floating text tag at
// the middle of its line: no extension lines, no dimension line, no arrows.
// A dimension is now DRAWN in screen pixels, so it keeps one size at every
// zoom: extension lines a small gap off the geometry and a little past the
// dimension line, the dimension line broken around the value, arrows of one
// size, the value level on the screen. Diameters and radii get a leader:
// an arrow on the rim, a line out, a short level shoulder, then the value.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { DIM, layoutLinear, layoutLeader } from '../src/lib/dimension-draw.ts'

const dist = (p, q) => Math.hypot(q.x - p.x, q.y - p.y)
const close = (a, b, msg) => assert.ok(Math.abs(a - b) < 1e-6, `${msg}: ${a} vs ${b}`)

/** The tag's box on screen (always level). */
const box = (c, w) => ({ x0: c.x - w / 2, x1: c.x + w / 2, y0: c.y - DIM.tagH / 2, y1: c.y + DIM.tagH / 2 })

/** Whether a segment passes through the INSIDE of a level box (touching
 *  its edge is allowed: that is where a broken line stops). */
function crossesBox([p, q], b) {
  const shrink = 0.5
  const x0 = b.x0 + shrink
  const x1 = b.x1 - shrink
  const y0 = b.y0 + shrink
  const y1 = b.y1 - shrink
  for (let i = 0; i <= 200; i += 1) {
    const t = i / 200
    const x = p.x + (q.x - p.x) * t
    const y = p.y + (q.y - p.y) * t
    if (x > x0 && x < x1 && y > y0 && y < y1) return true
  }
  return false
}

/** Tip and the middle of the base of an arrow triangle [tip, b1, b2]. */
const arrowAxis = ([tip, b1, b2]) => ({ tip, base: { x: (b1.x + b2.x) / 2, y: (b1.y + b2.y) / 2 } })

test('a dimension keeps one size on screen at every zoom', () => {
  for (const scale of [1, 4]) {
    const a = { x: 100 * scale, y: 300 }
    const b = { x: 100 * scale + 120 * scale, y: 300 }
    const d = layoutLinear(a, b, { x: a.x + 60 * scale, y: 200 }, 60)
    assert.ok(d)
    for (const t of d.arrows) {
      const { tip, base } = arrowAxis(t)
      close(dist(tip, base), DIM.arrowLen, 'arrow length')
      close(dist(t[1], t[2]), 2 * DIM.arrowHalf, 'arrow width')
    }
    // Extension lines: a gap off the geometry, past the dimension line.
    assert.equal(d.extension.length, 2)
    close(dist(a, d.extension[0][0]), DIM.gap, 'gap at a')
    close(dist(b, d.extension[1][0]), DIM.gap, 'gap at b')
    close(dist(a, d.extension[0][1]), DIM.offset + DIM.overshoot, 'overshoot at a')
    close(dist(b, d.extension[1][1]), DIM.offset + DIM.overshoot, 'overshoot at b')
  }
})

test('the dimension line stands off the side away from the sketch', () => {
  const a = { x: 100, y: 300 }
  const b = { x: 300, y: 300 }
  // The sketch lies above the line (smaller y on screen) ...
  const below = layoutLinear(a, b, { x: 200, y: 200 }, 60)
  assert.ok(below && below.tag.y > 300, 'drawn below, away from the sketch')
  // ... or below it.
  const above = layoutLinear(a, b, { x: 200, y: 400 }, 60)
  assert.ok(above && above.tag.y < 300, 'drawn above, away from the sketch')
})

test('the dimension line is broken around the value, which sits level in the middle', () => {
  for (const [a, b] of [
    [{ x: 100, y: 300 }, { x: 340, y: 300 }],
    [{ x: 100, y: 100 }, { x: 100, y: 340 }],
    [{ x: 100, y: 100 }, { x: 300, y: 260 }],
  ]) {
    const w = 64
    const d = layoutLinear(a, b, null, w)
    assert.ok(d)
    assert.equal(d.line.length, 2, 'two pieces, one each side of the value')
    const bx = box(d.tag, w)
    for (const seg of d.line) assert.ok(!crossesBox(seg, bx), 'no piece runs through the value')
    // ... and the break is no wider than the value: each piece stops just
    // short of the tag, at any slope.
    for (const end of [d.line[0][1], d.line[1][0]]) {
      const gx = Math.max(bx.x0 - end.x, 0, end.x - bx.x1)
      const gy = Math.max(bx.y0 - end.y, 0, end.y - bx.y1)
      assert.ok(Math.hypot(gx, gy) <= DIM.tagGap + 1e-6, `break hugs the value (${Math.hypot(gx, gy)})`)
    }
    // Both pieces reach the arrows at the ends of the dimension line.
    const ends = d.arrows.map((t) => t[0])
    assert.ok(d.line.some((s) => dist(s[0], ends[0]) < 1e-6 || dist(s[1], ends[0]) < 1e-6))
    assert.ok(d.line.some((s) => dist(s[0], ends[1]) < 1e-6 || dist(s[1], ends[1]) < 1e-6))
    // The value is centred between the arrows.
    const mid = { x: (ends[0].x + ends[1].x) / 2, y: (ends[0].y + ends[1].y) / 2 }
    close(dist(mid, d.tag), 0, 'value centred')
    // Arrows point OUT to the extension lines.
    for (const t of d.arrows) {
      const { tip, base } = arrowAxis(t)
      assert.ok(dist(base, d.tag) < dist(tip, d.tag), 'arrow points outward')
    }
  }
})

test('a dimension too short for its value puts the arrows outside and the value beyond', () => {
  const a = { x: 200, y: 300 }
  const b = { x: 230, y: 300 }
  const w = 64
  const d = layoutLinear(a, b, { x: 215, y: 200 }, w)
  assert.ok(d)
  for (const t of d.arrows) {
    const { tip, base } = arrowAxis(t)
    // Outside: the base lies outside the span, the arrow points IN.
    assert.ok(base.x < 200 - 1e-6 || base.x > 230 + 1e-6, 'arrow sits outside the span')
    assert.ok(Math.abs(tip.x - 200) < 1e-6 || Math.abs(tip.x - 230) < 1e-6, 'tip on the extension line')
  }
  const bx = box(d.tag, w)
  assert.ok(bx.x0 > 230, 'value beyond the second extension line')
  for (const seg of d.line) assert.ok(!crossesBox(seg, bx), 'no line through the value')
})

test('a dimension between two coincident points draws nothing', () => {
  assert.equal(layoutLinear({ x: 5, y: 5 }, { x: 5, y: 5 }, null, 40), null)
})

test('a diameter or radius is a leader: arrow on the rim, a line out, a level shoulder, the value', () => {
  const centre = { x: 400, y: 300 }
  for (const rim of [
    { x: 400 + 50 * Math.SQRT1_2, y: 300 - 50 * Math.SQRT1_2 },
    { x: 400 - 50 * Math.SQRT1_2, y: 300 - 50 * Math.SQRT1_2 },
  ]) {
    const w = 64
    const d = layoutLeader(rim, centre, w)
    assert.ok(d)
    assert.equal(d.extension.length, 0)
    assert.equal(d.arrows.length, 1)
    const { tip, base } = arrowAxis(d.arrows[0])
    close(dist(tip, rim), 0, 'arrow tip on the rim')
    close(dist(tip, base), DIM.arrowLen, 'arrow length')
    assert.ok(dist(base, centre) > dist(tip, centre), 'arrow comes in from outside')
    // Leader out along the radius, then a level shoulder.
    assert.equal(d.line.length, 2)
    const [out, shoulder] = d.line
    close(dist(out[0], rim), 0, 'leader starts on the rim')
    close(dist(out[0], out[1]), DIM.leader, 'leader length')
    close(shoulder[0].y, shoulder[1].y, 'shoulder is level')
    close(dist(shoulder[0], shoulder[1]), DIM.shoulder, 'shoulder length')
    // The value continues the shoulder, on the rim's side of the circle.
    const bx = box(d.tag, w)
    if (rim.x > centre.x) close(bx.x0, shoulder[1].x + DIM.tagGap, 'value to the right')
    else close(bx.x1, shoulder[1].x - DIM.tagGap, 'value to the left')
    close(d.tag.y, shoulder[1].y, 'value level with the shoulder')
  }
})

test('a leader from a point at the centre still has a direction', () => {
  const d = layoutLeader({ x: 10, y: 10 }, { x: 10, y: 10 }, 40)
  assert.ok(d)
  assert.ok(d.line.every(([p, q]) => [p.x, p.y, q.x, q.y].every(Number.isFinite)))
})

// ── Where each dimension sits on the sketch (plane units) ─────────────
import { dimensionGeometry, sketchCentroid } from '../src/lib/sketch-bench.ts'

const P = (id, x, y, construction = false) => ({ id, x, y, is_fixed: false, is_construction: construction })
const L = (id, x0, y0, x1, y1, ends = null) => ({
  id,
  geometry: { Segment: { start: { x: x0, y: y0 }, end: { x: x1, y: y1 } } },
  is_construction: false,
  endpoints: ends,
})
const sketch = (o) => ({ id: 's', constraint_count: 0, points: [], lines: [], circles: [], arcs: [], splines: [], ellipses: [], polylines: [], rectangles: [], ...o })
const same = (p, q) => Math.abs(p[0] - q[0]) < 1e-9 && Math.abs(p[1] - q[1]) < 1e-9

test('a distance between two points is drawn between them', () => {
  const s = sketch({ points: [P('a', 0, 0), P('b', 40, 0)] })
  const g = dimensionGeometry('Distance', [{ Point: 'a' }, { Point: 'b' }], s)
  assert.equal(g.kind, 'linear')
  assert.ok(same(g.a, [0, 0]) && same(g.b, [40, 0]))
})

test('a distance from a point to a line is drawn square to the line', () => {
  const s = sketch({ points: [P('p', 10, 30)], lines: [L('l', -5, 0, 50, 0)] })
  for (const ents of [
    [{ Point: 'p' }, { Line: 'l' }],
    [{ Line: 'l' }, { Point: 'p' }],
  ]) {
    const g = dimensionGeometry('Distance', ents, s)
    assert.equal(g.kind, 'linear')
    assert.ok(same(g.a, [10, 30]), 'from the point')
    assert.ok(same(g.b, [10, 0]), 'to its foot on the line')
  }
})

test('a distance between two parallel lines is drawn square to both', () => {
  const s = sketch({ lines: [L('l1', 0, 0, 40, 0), L('l2', 0, 25, 40, 25)] })
  const g = dimensionGeometry('Distance', [{ Line: 'l1' }, { Line: 'l2' }], s)
  assert.equal(g.kind, 'linear')
  assert.ok(same(g.a, [20, 0]) && same(g.b, [20, 25]))
})

test('a length is drawn along its line', () => {
  const s = sketch({ lines: [L('l', 0, 0, 30, 40)] })
  const g = dimensionGeometry('Length', [{ Line: 'l' }], s)
  assert.ok(g.kind === 'linear' && same(g.a, [0, 0]) && same(g.b, [30, 40]))
})

test('a diameter leads from the rim, up and to the right; a radius from the middle of its arc', () => {
  const s = sketch({
    circles: [{ id: 'c', cx: 10, cy: 5, radius: 8, is_construction: false }],
    arcs: [
      { id: 'up', cx: 0, cy: 0, radius: 5, start_angle: 0, end_angle: Math.PI, ccw: true, is_construction: false },
      { id: 'down', cx: 0, cy: 0, radius: 5, start_angle: 0, end_angle: Math.PI, ccw: false, is_construction: false },
    ],
  })
  const d = dimensionGeometry('Diameter', [{ Circle: 'c' }], s)
  assert.equal(d.kind, 'leader')
  assert.ok(same(d.centre, [10, 5]))
  assert.ok(Math.abs(Math.hypot(d.rim[0] - 10, d.rim[1] - 5) - 8) < 1e-9, 'rim on the circle')
  assert.ok(d.rim[0] > 10 && d.rim[1] > 5, 'up and to the right')
  // The arc's middle, on the side the arc actually runs.
  const up = dimensionGeometry('Radius', [{ Arc: 'up' }], s)
  assert.ok(same(up.rim, [0, 5]), `ccw arc from 0 to pi bulges up: ${up.rim}`)
  const down = dimensionGeometry('Radius', [{ Arc: 'down' }], s)
  assert.ok(same(down.rim, [0, -5]), `cw arc from 0 to pi bulges down: ${down.rim}`)
})

test('an angle, a zero distance or a missing entity is not drawn as a line (it stays a tag)', () => {
  const s = sketch({ points: [P('p', 5, 0)], lines: [L('l', 0, 0, 10, 0), L('m', 0, 0, 0, 10)] })
  assert.equal(dimensionGeometry('Angle', [{ Line: 'l' }, { Line: 'm' }], s), null)
  assert.equal(dimensionGeometry('Distance', [{ Point: 'p' }, { Line: 'l' }], s), null)
  assert.equal(dimensionGeometry('Distance', [{ Point: 'p' }, { Point: 'gone' }], s), null)
})

test('a dimension stands away from the middle of the drawn sketch, not its construction', () => {
  const s = sketch({ points: [P('a', 0, 0), P('b', 10, 0), P('c', 10, 10), P('d', 0, 10), P('g', 500, 500, true)] })
  assert.ok(same(sketchCentroid(s), [5, 5]))
  assert.equal(sketchCentroid(sketch({})), null)
})

// ── Constraint marks keep clear of dimensions (U4, 2026-12-12) ────────
// Live check: the V mark on a rectangle's right edge sat under the 60 mm
// tag -- every mark moved a fixed 10 px right and up, whatever side the
// dimension took. A mark now stands just off its curve on the OUTSIDE, as
// SolidCraft draws them, and steps INSIDE when a dimension is there.
import { GLYPH, layoutLinear as lay, placeGlyph, tagBox } from '../src/lib/dimension-draw.ts'

const glyphBox = (p) => ({ x0: p.x - GLYPH.half, x1: p.x + GLYPH.half, y0: p.y - GLYPH.half, y1: p.y + GLYPH.half })
const overlap = (a, b) => a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1

test('a mark stands just outside its curve when nothing is there', () => {
  const at = { x: 400, y: 300 }
  const p = placeGlyph(at, { x: 1, y: 0 }, { x: 0, y: 1 }, 0, { boxes: [], segments: [] })
  close(p.x, 400 + GLYPH.off, 'outside along the normal')
  close(p.y, 300, 'level with the anchor')
})

test("a mark steps inside when its edge's dimension stands outside", () => {
  // A rectangle's right edge, x = 400 from y = 100 to 400; the sketch's
  // middle is to the left, so its 60 mm dimension stands to the right.
  const a = { x: 400, y: 400 }
  const b = { x: 400, y: 100 }
  const w = 58
  const d = lay(a, b, { x: 200, y: 250 }, w)
  const obstacles = { boxes: [tagBox(d.tag, w)], segments: [...d.extension, ...d.line] }
  const p = placeGlyph({ x: 400, y: 250 }, { x: 1, y: 0 }, { x: 0, y: -1 }, 0, obstacles)
  close(p.x, 400 - GLYPH.off, 'inside')
  assert.ok(!overlap(glyphBox(p), tagBox(d.tag, w)), 'clear of the value')
})

test('a mark steps inside when a dimension line runs through its outside spot', () => {
  const seg = [{ x: 414, y: 0 }, { x: 414, y: 600 }]
  const p = placeGlyph({ x: 400, y: 300 }, { x: 1, y: 0 }, { x: 0, y: 1 }, 0, { boxes: [], segments: [seg] })
  close(p.x, 400 - GLYPH.off, 'inside')
})

test('a mark that would hit something on both sides stays outside', () => {
  const boxes = [glyphBox({ x: 400 + GLYPH.off, y: 300 }), glyphBox({ x: 400 - GLYPH.off, y: 300 })]
  const p = placeGlyph({ x: 400, y: 300 }, { x: 1, y: 0 }, { x: 0, y: 1 }, 0, { boxes, segments: [] })
  close(p.x, 400 + GLYPH.off, 'outside')
})

test('several marks on one curve fan out along it, not on top of each other', () => {
  const ps = [0, 1, 2].map((n) => placeGlyph({ x: 400, y: 300 }, { x: 0, y: -1 }, { x: 1, y: 0 }, n, { boxes: [], segments: [] }))
  for (let i = 1; i < ps.length; i += 1) {
    close(ps[i].x - ps[i - 1].x, GLYPH.step, 'one step along the curve')
    assert.ok(!overlap(glyphBox(ps[i]), glyphBox(ps[i - 1])), 'apart')
  }
})
