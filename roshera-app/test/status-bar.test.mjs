import { test } from 'node:test'
import assert from 'node:assert/strict'
import { formatPoint, underCursorLabel, soundLabel } from '../src/lib/status-bar.ts'

test('a cursor point reads as X Y Z in millimetres, two decimals', () => {
  assert.equal(formatPoint([12.4, -3, 20.006]), 'X 12.40  Y −3.00  Z 20.01')
})

test('no point under the cursor reads as a dash', () => {
  assert.equal(formatPoint(null), '—')
})

test('what is under the cursor names the part and its kernel face', () => {
  assert.equal(underCursorLabel({ part: 'Flange', faceId: 56 }), 'Flange · face 56')
  assert.equal(underCursorLabel({ part: 'Flange', faceId: undefined }), 'Flange')
  assert.equal(underCursorLabel(null), 'nothing')
})

test('the history verdict: sound, not sound, or unknown when unread', () => {
  assert.deepEqual(soundLabel({ loaded: true, sound: true }), { text: '✓ sound', tone: 'positive' })
  assert.deepEqual(soundLabel({ loaded: true, sound: false }), { text: '✗ not sound', tone: 'negative' })
  assert.deepEqual(soundLabel({ loaded: false, sound: true }), { text: 'history unread', tone: 'muted' })
})

test('only the nearest part under the cursor reports (a part behind never overwrites it)', async () => {
  const { isNearestHit } = await import('../src/lib/status-bar.ts')
  const front = { id: 'front' }
  const back = { id: 'back' }
  const intersections = [{ eventObject: front }, { eventObject: back }]
  assert.equal(isNearestHit(intersections, front), true)
  assert.equal(isNearestHit(intersections, back), false)
  assert.equal(isNearestHit([], front), false)
})

test('an empty history is neither sound nor unsound: it says there is nothing yet', () => {
  assert.deepEqual(soundLabel({ loaded: true, sound: false, empty: true }), { text: 'no features yet', tone: 'muted' })
})

// Varun 2026-12-14: "the location of mouse is clear" in SolidCraft. While a
// sketch is open the bar reads the cursor in the sketch's own X and Y, and
// what it snapped to.
test('the sketch cursor reads in sketch coordinates, with what it snapped to', async () => {
  const { formatSketchPoint } = await import('../src/lib/status-bar.ts')
  assert.equal(formatSketchPoint(null), '—')
  assert.equal(formatSketchPoint({ at: [12, -3.5], kind: 'grid' }), 'X 12.00  Y −3.50 · grid')
  assert.equal(formatSketchPoint({ at: [0, 0], kind: 'origin' }), 'X 0.00  Y 0.00 · origin')
  assert.equal(formatSketchPoint({ at: [4, 2], kind: 'endpoint' }), 'X 4.00  Y 2.00 · end point')
  assert.equal(formatSketchPoint({ at: [4, 2], kind: 'none' }), 'X 4.00  Y 2.00')
})

// Sketch audit 2026-12-14: a document holding only a sketch read "not sound"
// -- the history check wants at least one solid, but a sketch-only document
// is not unsound, it has no part yet.
test('a document with only sketches has no verdict to give, and says so', () => {
  assert.deepEqual(soundLabel({ loaded: true, sound: false, sketchesOnly: true }), { text: 'sketches only, no part yet', tone: 'muted' })
  assert.deepEqual(soundLabel({ loaded: true, sound: false }).tone, 'negative', 'a part that is not sound still says so')
})
