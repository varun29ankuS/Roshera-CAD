// Run: node --experimental-strip-types --test test/tool-fields.test.mjs
//
// The tool panel, built once (step 1 of the parity build order, 2026-12-12):
// every tool is its fields, what it needs picked, a preview and a commit. A
// field's text is read here, once, for the panel and for the value box on the
// model alike -- so a typed "20" means the same in both, and OK is off with
// the reason the value cannot be used.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readField, readValues, escapeStep, unitOf } from '../src/lib/tools/fields.ts'

const length = { key: 'distance', label: 'Distance', kind: 'length', initial: 10 }
const count = { key: 'count', label: 'Count', kind: 'count', initial: 3, min: 2, max: 360 }
const angle = { key: 'angle', label: 'Angle', kind: 'angle', initial: 360, min: 1, max: 360 }
const plane = { key: 'plane', label: 'Plane', kind: 'choice', initial: 'xy', options: [['xy', 'XY'], ['yz', 'YZ'], ['xz', 'XZ']] }

test('a length is a positive number of mm; text that is not one says why', () => {
  assert.deepEqual(readField(length, '20'), { value: 20 })
  assert.deepEqual(readField(length, ' 2.5 '), { value: 2.5 })
  assert.deepEqual(readField(length, '20 mm'), { value: 20 }, 'the unit may be typed')
  assert.equal(readField(length, '').reason, 'Type the distance')
  assert.equal(readField(length, 'abc').reason, 'Distance is not a number')
  assert.equal(readField(length, '0').reason, 'Distance must be more than 0 mm')
  assert.equal(readField(length, '-4').reason, 'Distance must be more than 0 mm')
})

test('a count is a whole number within its range', () => {
  assert.deepEqual(readField(count, '6'), { value: 6 })
  assert.equal(readField(count, '2.5').reason, 'Count must be a whole number')
  assert.equal(readField(count, '1').reason, 'Count must be at least 2')
  assert.equal(readField(count, '400').reason, 'Count must be at most 360')
})

test('an angle stays in its range, in degrees', () => {
  assert.deepEqual(readField(angle, '90°'), { value: 90 })
  assert.equal(readField(angle, '400').reason, 'Angle must be at most 360°')
})

test('a choice is one of its options', () => {
  assert.deepEqual(readField(plane, 'yz'), { value: 'yz' })
  assert.equal(readField(plane, 'ab').reason, 'Pick a plane')
})

test("a tool's values are read together; the first bad one is named", () => {
  assert.deepEqual(readValues([length, count], { distance: '5', count: '4' }), { values: { distance: 5, count: 4 } })
  assert.deepEqual(readValues([length, count], { distance: 'x', count: '1' }), { key: 'distance', reason: 'Distance is not a number' })
  // A field never typed into reads its initial value.
  assert.deepEqual(readValues([length], {}), { values: { distance: 10 } })
})

test('units print as the panel shows them', () => {
  assert.equal(unitOf('length'), 'mm')
  assert.equal(unitOf('angle'), '°')
  assert.equal(unitOf('count'), '')
})

test('Esc peels one layer: an open tool first, then the selection', () => {
  assert.equal(escapeStep({ toolOpen: true }), 'close-tool')
  assert.equal(escapeStep({ toolOpen: false }), 'deselect')
})

test('a station along an edge is a fraction from 0 to 1, both ends included', () => {
  const station = { key: 's0', label: 'Station', kind: 'ratio', initial: 0 }
  assert.deepEqual(readField(station, '0'), { value: 0 })
  assert.deepEqual(readField(station, '1'), { value: 1 })
  assert.deepEqual(readField(station, '0.25'), { value: 0.25 })
  assert.equal(readField(station, '1.5').reason, 'Station must be at most 1')
  assert.equal(readField(station, '-0.1').reason, 'Station must be at least 0')
  assert.equal(unitOf('ratio'), '')
})
