// Run: node --experimental-strip-types --test test/grid-rule.test.mjs
//
// U6 workview (Varun 2026-12-12: "do you see the lines in the workview ? why
// arent they looking like in solidcraft ?"). Our grid was a fixed 1 mm /
// 10 mm lattice faded out 80 mm from the camera: zoomed out it packed into a
// dense mesh, zoomed in it ran out. Now the grid follows the view, by the
// rule SolidCraft documents in crates/viewport/src/grid.rs and
// crates/engine/src/view.rs: the minor step is 1, 2 or 5 times a power of
// ten near a tenth of the view's half height, the major five minor; near a
// change of step the two spacings cross-fade; the grid reaches three half
// heights (further at a slant) and fades out with the distance from the
// middle of the view.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { GRID_WIDTH, gridBlend, gridExt, gridFade, gridLineAlpha, gridStep } from '../src/lib/grid-rule.ts'

const near = (a, b, msg, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps * Math.max(1, Math.abs(b)), `${msg}: ${a} vs ${b}`)

test('the grid steps by 1, 2 and 5 with the view', () => {
  assert.deepEqual(gridStep(1000), { minor: 100, major: 500 })
  assert.deepEqual(gridStep(300), { minor: 20, major: 100 })
  assert.deepEqual(gridStep(600), { minor: 50, major: 250 })
  assert.deepEqual(gridStep(10), { minor: 1, major: 5 })
  const z = gridStep(0)
  assert.ok(z.minor > 0 && z.major === 5 * z.minor, 'a view with no height still has a step')
})

test('the number of lines across the view stays about the same at every zoom', () => {
  for (const hh of [3, 17, 80, 450, 2600, 12000]) {
    const { minor } = gridStep(hh)
    const across = (2 * hh) / minor
    // 20 to just under 50: the step is 1, 2 or 5 x 10^n near a tenth of
    // the half height, so it never falls behind the zoom by more than 2.5x.
    assert.ok(across >= 20 && across < 50, `${hh}: ${across} minor lines across`)
  }
})

test('the grid reaches as far as the view is wide, and further at a slant', () => {
  const { major } = gridStep(40)
  const flat = gridExt(40, major, 1)
  near(flat, Math.ceil((40 * 3) / major) * major, 'face on')
  assert.ok(gridExt(40, major, 0.5) > flat, 'at a slant it reaches further')
  assert.ok(Number.isFinite(gridExt(40, major, 0)), 'edge on it keeps a usable size')
})

test('the grid is whole in the middle of the view and gone before its own edge', () => {
  const hh = 50
  const f = gridFade(hh, 1)
  near(f.start, 0.6 * hh, 'full strength out to 0.6 of the view')
  near(f.end, 2.2 * hh, 'gone by 2.2 half heights')
  const slanted = gridFade(hh, 0.3)
  assert.ok(slanted.end > f.end, 'seen at a slant, the ground stretches and so does the fade')
  // Gone before the grid's own edge at every zoom and slant.
  for (const h of [0.5, 7, 50, 333, 9000]) {
    for (const sl of [1, 0.7, 0.3, 0.05, 0]) {
      assert.ok(gridFade(h, sl).end <= gridExt(h, gridStep(h).major, sl), `${h} at ${sl}`)
    }
  }
})

test('away from a change of step only one spacing is drawn, at full strength', () => {
  const b = gridBlend(300) // half height / 10 = 30: well inside the 20 mm step
  assert.equal(b.lo, 20)
  assert.equal(b.hi, 20)
  assert.equal(gridLineAlpha(1, 1, b), 1)
  assert.equal(gridLineAlpha(0, 0, b), 0)
})

test('at a change of step the two spacings cross-fade and the shared lines never fade', () => {
  // 1 mm -> 2 mm: nested -- every 2 mm line is a 1 mm line too.
  const nested = gridBlend(20) // half height / 10 = 2: the switch itself
  assert.equal(nested.lo, 1)
  assert.equal(nested.hi, 2)
  near(gridLineAlpha(1, 0, nested), 0.5, 'a line only the finer spacing has is half strength')
  assert.equal(gridLineAlpha(1, 1, nested), 1, 'a line both have stays whole')
  // 2 mm -> 5 mm: not nested (0 2 4 5 6 8 10): the two are never seen at
  // once -- at the switch only the lines both have (every 10 mm) remain.
  const apart = gridBlend(50)
  assert.equal(apart.lo, 2)
  assert.equal(apart.hi, 5)
  assert.equal(gridLineAlpha(1, 0, apart), 0, 'the finer spacing is gone')
  assert.equal(gridLineAlpha(0, 1, apart), 0, 'the coarser one not yet in')
  assert.equal(gridLineAlpha(1, 1, apart), 1, 'the shared lines stay')
})

test('zooming through a change of step never makes a line jump in strength', () => {
  // Sweep the half height through every switch of two decades and check the
  // strength of each kind of line changes smoothly.
  // The strength of the line at each place on the plane (every 0.5 mm out
  // to 500 mm) must change smoothly as the view zooms -- across the moment a
  // cross-fade starts or ends too.
  const on = (x, step) => (Math.abs(x / step - Math.round(x / step)) < 1e-9 ? 1 : 0)
  const places = Array.from({ length: 1001 }, (_, k) => k * 0.5)
  let prev = null
  for (let i = 0; i <= 4000; i += 1) {
    const hh = 10 * 10 ** (i / 2000) // 10 .. 1000
    const b = gridBlend(hh)
    const s = places.map((x) => gridLineAlpha(on(x, b.lo), on(x, b.hi), b))
    if (prev) {
      for (let k = 0; k < places.length; k += 1) {
        assert.ok(Math.abs(s[k] - prev[k]) < 0.05, `the line at ${places[k]} mm jumps at half height ${hh}: ${prev[k]} -> ${s[k]}`)
      }
    }
    prev = s
  }
})

test('minor lines are finer than major lines', () => {
  assert.ok(GRID_WIDTH.minor < GRID_WIDTH.major)
})

// ── Which plane the grid lies on (Varun 2026-12-12: "look at solidcraft
// grid when looking at parts in ortho view ... the lines are properly
// spaced"). In the Front or Right view our ground grid was seen edge-on --
// one line, or nothing. The grid now stands on the upright origin plane that
// faces the view, as SolidCraft's grid_plane does.
import { gridPlane } from '../src/lib/grid-rule.ts'

test('the grid lies on the ground, and stands up facing a front or side view', () => {
  assert.equal(gridPlane([0, 0, 1], 'xy'), 'xy', 'top')
  assert.equal(gridPlane([0.4, -0.6, 0.7], 'xy'), 'xy', 'iso')
  assert.equal(gridPlane([0, -1, 0], 'xy'), 'xz', 'front')
  assert.equal(gridPlane([0, 1, 0], 'xy'), 'xz', 'back')
  assert.equal(gridPlane([1, 0, 0], 'xy'), 'yz', 'right')
  assert.equal(gridPlane([-1, 0, 0], 'xy'), 'yz', 'left')
})

test('a view hovering at a threshold does not flicker the grid', () => {
  // About 13 degrees above the ground: between entering (11.5) and leaving (15).
  const b = [0, -Math.cos(0.23), Math.sin(0.23)]
  assert.equal(gridPlane(b, 'xy'), 'xy', 'not yet upright')
  assert.equal(gridPlane(b, 'xz'), 'xz', 'not yet back down')
  // Turning from Front toward Right, the wall changes only near the side view,
  // never at the 45 degree crossing.
  const diag = [Math.SQRT1_2, -Math.SQRT1_2, 0]
  assert.equal(gridPlane(diag, 'xz'), 'xz')
  assert.equal(gridPlane(diag, 'yz'), 'yz')
  assert.equal(gridPlane([0.99, -0.14, 0], 'xz'), 'yz', 'close to the Right view')
})

test('a broken view direction keeps the ground', () => {
  assert.equal(gridPlane([NaN, 0, 0], 'xz'), 'xy')
})
