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

// The same step flashes in the viewport: the faces it made, amber, fading at
// constant speed to nothing over 600 ms.
test('the viewport flash fades linearly from its peak to nothing', async () => {
  const { flashOpacity } = await import('../src/lib/fresh-rows.ts')
  assert.equal(flashOpacity(0), 0.55)
  assert.equal(flashOpacity(300), 0.275)
  assert.equal(flashOpacity(600), 0)
  assert.equal(flashOpacity(900), 0)
  assert.equal(flashOpacity(-10), 0.55)
})

test('the tree hands fresh steps to the viewport, which flashes their faces', async () => {
  const { readFileSync } = await import('node:fs')
  const read = (p) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8')
  assert.match(read('components/panels/ChapterList.tsx'), /useFreshSteps\.getState\(\)\.flash\(/)
  const flash = read('components/viewport/FreshFlash.tsx')
  assert.match(flash, /flashOpacity\(/)
  assert.match(flash, /prefers-reduced-motion/)
  assert.match(read('components/viewport/CADViewport.tsx'), /<FreshFlash \/>/)
})

// A primitive or boolean makes a whole new part, which has no step faces to
// find: a part that just appeared in the view flashes whole. Same rule --
// never on load.
test('a part that just appeared is fresh by the same rule, and flashes whole', async () => {
  assert.deepEqual([...freshAnchors(['a', 'b'], ['a', 'b', 'c'])], ['c'])
  assert.deepEqual([...freshAnchors(null, ['a', 'b'])], [])
  const { readFileSync } = await import('node:fs')
  const flash = readFileSync(new URL('../src/components/viewport/FreshFlash.tsx', import.meta.url), 'utf8')
  assert.match(flash, /freshAnchors\(/, 'new parts by the same rule')
  assert.match(flash, /objectOrder/)
})
