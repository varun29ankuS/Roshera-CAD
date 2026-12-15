// Run: node --experimental-strip-types --test test/origin-group.test.mjs
//
// The browser's reference geometry read like a debug dump: a "datums" row
// over ASCII tree lines and camel-case names ("├─ FrontPlane", "└─ Z-Axis"),
// unlike every other row. SolidCraft's browser calls it Origin. It is now an
// Origin folder in the same rows as the parts, with plain names that say
// which plane is which.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { datumLabel } from '../src/lib/datum-label.ts'

const d = (over) => ({ id: 1, name: 'x', kind: 'plane', origin: [0, 0, 0], visible: true, is_default: true, ...over })

test('the default reference geometry reads in plain words, each plane with its axes', () => {
  assert.equal(datumLabel(d({ kind: 'origin', name: 'Origin' })), 'Origin point')
  assert.equal(datumLabel(d({ name: 'FrontPlane', plane_orientation: 'xz' })), 'Front plane (XZ)')
  assert.equal(datumLabel(d({ name: 'TopPlane', plane_orientation: 'xy' })), 'Top plane (XY)')
  assert.equal(datumLabel(d({ name: 'RightPlane', plane_orientation: 'yz' })), 'Right plane (YZ)')
  assert.equal(datumLabel(d({ kind: 'axis', name: 'X-Axis', axis_direction: 'x' })), 'X axis')
  assert.equal(datumLabel(d({ kind: 'axis', name: 'Z-Axis', axis_direction: 'z' })), 'Z axis')
})

test('a datum a person made keeps the name they gave it', () => {
  assert.equal(datumLabel(d({ name: 'Mounting face', plane_orientation: 'custom', is_default: false })), 'Mounting face')
})

test('the browser draws the Origin folder in the parts rows, not the debug tree', async () => {
  const { readFileSync } = await import('node:fs')
  const tree = readFileSync(new URL('../src/components/panels/ModelTree.tsx', import.meta.url), 'utf8')
  assert.match(tree, /<OriginGroup\b/)
  assert.doesNotMatch(tree, /datumNodes\.map\(/)
})
