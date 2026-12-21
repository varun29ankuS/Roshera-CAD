// Run: node --experimental-strip-types --test test/board-icons.test.mjs
//
// Blackboard round B3 (2026-12-21), Varun's decision 3: "Redraw the Check icon
// (no amber tick) and the Sketch icon (no green) in plain blue-and-amber, so
// green appears only on the certified stamp." The step rows draw the ribbon's
// own icons, so these two are the ribbon's too.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { MODEL_GLYPHS, BLUE, AMBER } = await import('../src/lib/model-glyphs.ts')

/** Every colour a glyph paints with. */
const colours = (svg) => [...svg.matchAll(/(?:fill|stroke|stop-color)="([^"]+)"/g)].map((m) => m[1].toLowerCase())
const ALLOWED = new Set([...Object.values(BLUE), ...Object.values(AMBER)].map((c) => c.toLowerCase()).concat(['none', 'currentcolor', '#fff', '#ffffff']))
/** A colour reads green when its green channel clearly leads. */
function isGreen(c) {
  const hex = /^#([0-9a-f]{6})$/.exec(c)
  const rgba = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(c)
  const [r, g, b] = hex ? [0, 2, 4].map((i) => parseInt(hex[1].slice(i, i + 2), 16)) : rgba ? rgba.slice(1, 4).map(Number) : [0, 0, 0]
  return g > r + 30 && g > b + 30
}

for (const id of ['board.check', 'sketch.new']) {
  test(`${id} is drawn in blue and amber only, with no green`, () => {
    const used = colours(MODEL_GLYPHS[id])
    assert.ok(used.length > 0)
    for (const c of used) {
      assert.ok(!isGreen(c), `${id} paints green ${c}`)
      assert.ok(ALLOWED.has(c) || /^rgba\(47,\s*143,\s*224/.test(c) || /^rgba\(242,\s*157,\s*11/.test(c), `${id} paints ${c}, outside the blue-and-amber set`)
    }
  })
}

test('the check icon carries no tick: the tick is the certified stamp\'s alone', () => {
  // A tick is a two-segment polyline going down then up ("l2,2.2 l3.8,-4.4").
  assert.doesNotMatch(MODEL_GLYPHS['board.check'], /l\s*[\d.]+\s*,\s*[\d.]+\s+l\s*[\d.]+\s*,\s*-[\d.]+/)
})
