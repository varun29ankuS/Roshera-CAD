// Run: node --experimental-strip-types --test test/step-marks.test.mjs
//
// Blackboard round B3 (2026-12-21): the eleven state marks. A mark is derived
// from a row's status (six, unchanged) and from what the turn says around it;
// these pin the status-to-mark table (states.html + Varun's decision 1), the
// one-meaning-per-colour rule, and the ongoing mark's four fixed frames.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { STEP_MARKS, STATUS_MARK, markOfStatus, markOfSoundness, MARK_TONE, MARK_WORD, markSvg, markMarkup, ONGOING_FRAMES, ONGOING_STILL_FRAME } =
  await import('../src/lib/step-marks.ts')
const { STEP_STATUSES } = await import('../src/lib/blackboard-cards.ts')

test('there are exactly eleven marks', () => {
  assert.deepEqual([...STEP_MARKS].sort(), ['cert', 'done', 'failed', 'ongoing', 'refused', 'replaced', 'skip', 'todo', 'undone', 'unsure', 'wait'])
})

test("today's six statuses map to their marks as the states table says", () => {
  assert.deepEqual(
    Object.fromEntries(STEP_STATUSES.map((s) => [s, markOfStatus(s)])),
    { done: 'done', refused: 'refused', failed: 'failed', running: 'ongoing', unsure: 'unsure', unchecked: 'done' },
  )
  assert.equal(Object.keys(STATUS_MARK).length, STEP_STATUSES.length)
})

test('no step status earns the green stamp: certified comes only from a sound certificate', () => {
  for (const s of STEP_STATUSES) assert.notEqual(markOfStatus(s), 'cert', s)
  assert.equal(markOfSoundness(true), 'cert')
  assert.equal(markOfSoundness(false), 'failed')
  assert.equal(markOfSoundness(null), 'unsure')
  assert.equal(markOfSoundness(undefined), 'unsure')
})

test('one meaning per colour: green only for cert, red only for failed, blue only for you', () => {
  const green = STEP_MARKS.filter((m) => /emerald|green|positive/.test(MARK_TONE[m]))
  const red = STEP_MARKS.filter((m) => /red|destructive/.test(MARK_TONE[m]))
  const blue = STEP_MARKS.filter((m) => /sky|blue/.test(MARK_TONE[m]))
  const amber = STEP_MARKS.filter((m) => /refused|caution|amber/.test(MARK_TONE[m]))
  assert.deepEqual(green, ['cert'])
  assert.deepEqual(red, ['failed'])
  assert.deepEqual(blue.sort(), ['unsure', 'wait'])
  assert.deepEqual(amber, ['refused'])
  for (const m of STEP_MARKS) assert.ok(MARK_WORD[m].length > 0, m)
})

test('the ongoing mark steps through four fixed frames and the still frame is the half', () => {
  assert.equal(ONGOING_FRAMES, 4)
  assert.equal(ONGOING_STILL_FRAME, 2)
  const frames = [0, 1, 2, 3].map((f) => markSvg('ongoing', false, f))
  assert.equal(new Set(frames).size, 4, 'four different pictures')
  assert.ok(!frames[0].includes('<path'), 'frame 0 is the empty ring')
  for (const f of frames.slice(1)) assert.match(f, /<path d="M8 8 L8/, 'a quarter, a half, three quarters')
  // Never full: there is no fourth quarter.
  assert.equal(markSvg('ongoing', false, 3), markSvg('ongoing', false, 7))
  const animated = markMarkup('ongoing', { animate: true })
  assert.equal((animated.match(/class="mk-fr mk-fr\d"/g) ?? []).length, 4)
  assert.match(animated, /class="mk-still">/)
  assert.ok(animated.includes(`<g class="mk-still">${markSvg('ongoing', false, 2)}</g>`), 'reduced motion shows the half')
  assert.ok(!markMarkup('ongoing').includes('mk-fr'), 'a still mark draws no frames')
})

test('every mark draws, light and heavy, and the cut-outs take the colour under them', () => {
  for (const m of STEP_MARKS) {
    for (const heavy of [false, true]) {
      const svg = markSvg(m, heavy)
      assert.ok(svg.startsWith('<'), `${m} ${heavy}`)
      assert.ok(!/#[0-9a-f]{3,6}\b/i.test(svg), `${m} uses no fixed colour`)
    }
  }
  assert.match(markSvg('refused', true), /var\(--halo/)
  assert.match(markSvg('unsure', true), /var\(--halo/)
})
