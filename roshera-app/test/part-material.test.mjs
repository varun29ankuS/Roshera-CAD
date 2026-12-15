// Run: node --experimental-strip-types --test test/part-material.test.mjs
//
// Varun 2026-12-15 chose the Ocean & green palette (azure parts). The server
// gives every new part the same default grey (0.7, 0.7, 0.75); a part still in
// that untouched default is drawn in the app's part colour, and a colour a
// person chose stays as chosen.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { DEFAULT_PART_MATERIAL, partColour } from '../src/lib/part-material.ts'

test("a part in the server's default grey is drawn in the app's part colour", () => {
  assert.equal(DEFAULT_PART_MATERIAL.color, '#a6c4e4')
  assert.equal(partColour([0.7, 0.7, 0.75, 1]), '#a6c4e4')
  assert.equal(partColour([0.7000004, 0.7, 0.7499996, 1]), '#a6c4e4', 'float noise is still the default')
})

test('a colour a person chose stays as chosen', () => {
  assert.equal(partColour([1, 0, 0, 1]), '#ff0000')
  assert.equal(partColour([0.7, 0.7, 0.7, 1]), '#b3b3b3', 'a near-default grey that is not the default stays')
})
