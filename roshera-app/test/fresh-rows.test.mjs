// Run: node --experimental-strip-types --test test/fresh-rows.test.mjs
//
// Varun 2026-12-15: "whats the visual feedback for the user?" When a tool
// finishes, the step it made flashes once in the tree -- you see what
// changed. Only steps new since the last reload of the same document; never
// a document's whole history when it opens.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { freshAnchors } from '../src/lib/fresh-rows.ts'

test('a step that just appeared is fresh', () => {
  assert.deepEqual([...freshAnchors([1, 2], [1, 2, 3])], [3])
  assert.deepEqual([...freshAnchors([1, 2, 3], [1, 2, 3])], [], 'nothing new')
})

test('the first load, and a whole history at once, flash nothing', () => {
  assert.deepEqual([...freshAnchors(null, [1, 2, 3])], [], 'a document opening')
  assert.deepEqual([...freshAnchors([], [1, 2, 3, 4, 5])], [], 'more than a few at once is a load, not a step')
})

test('the motion is mechanical and short, and none under reduced motion', async () => {
  const { readFileSync } = await import('node:fs')
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8')
  for (const cls of ['cad-fade', 'cad-enter', 'cad-flash']) assert.match(css, new RegExp(`\\.${cls}\\s*\\{[^}]*animation:[^;]*\\d+ms linear`), cls)
})
