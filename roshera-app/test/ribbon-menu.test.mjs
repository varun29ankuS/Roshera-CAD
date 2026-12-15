// Run: node --experimental-strip-types --test test/ribbon-menu.test.mjs
//
// Varun 2026-12-14: "why does clicking the arrow to expand a tool group just
// open the same list again instead of showing the remaining tools?" The ▾
// listed the whole group, the buttons on the ribbon included. It lists only
// the tools NOT on the ribbon; a group with none has no ▾.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { menuBeyondFace } from '../src/lib/commands/group-menu.ts'

const group = {
  label: 'Modify',
  shown: ['model.fillet', 'model.chamfer'],
  menu: [
    { title: 'Edges', ids: ['model.fillet', 'model.fillet-variable', 'model.chamfer'] },
    { title: 'Faces', ids: ['model.press-pull'] },
    { title: 'Bodies', ids: ['model.shell'] },
  ],
}

test('the arrow lists only the tools that are not on the ribbon, in their sections', () => {
  assert.deepEqual(menuBeyondFace(group), [
    { title: 'Edges', ids: ['model.fillet-variable'] },
    { title: 'Faces', ids: ['model.press-pull'] },
    { title: 'Bodies', ids: ['model.shell'] },
  ])
})

test('a section left empty goes, and a group with nothing more has no list', () => {
  const g = { label: 'Sketch', shown: ['sketch.new'], menu: [{ ids: ['sketch.new'] }] }
  assert.deepEqual(menuBeyondFace(g), [])
  const h = { ...group, shown: ['model.fillet', 'model.fillet-variable', 'model.chamfer'] }
  assert.deepEqual(menuBeyondFace(h).map((s) => s.title), ['Faces', 'Bodies'])
})

test('the ribbon draws the arrow from what is beyond the face', async () => {
  const { readFileSync } = await import('node:fs')
  const ribbon = readFileSync(new URL('../src/components/layout/Ribbon.tsx', import.meta.url), 'utf8')
  assert.match(ribbon, /menuBeyondFace\(group\)/, 'the open menu lists the rest only')
  assert.match(ribbon, /menuBeyondFace\(g\)\.length > 0/, 'no arrow when nothing is beyond the face')
})

// Varun 2026-12-14: "the number of tools are too less" -- then, with every
// tool in, the Solid and Sketch faces ran ~2,800 px and scrolled sideways on a
// 1920 screen. A group shows its first two tools large and the rest small,
// three to a column (the established ribbon layout), so everything shows and
// the face fits.
test('a group shows its first two tools large and the rest small, three to a column', async () => {
  const { faceLayout } = await import('../src/lib/commands/group-menu.ts')
  assert.deepEqual(faceLayout(['a', 'b']), { large: ['a', 'b'], small: [] })
  assert.deepEqual(faceLayout(['a', 'b', 'c']), { large: ['a', 'b', 'c'], small: [] }, 'three fit large')
  assert.deepEqual(faceLayout(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']), { large: ['a', 'b'], small: ['c', 'd', 'e', 'f', 'g', 'h'] })
})

test('the open arrow shows the rest as a grid of tiles, in sections', async () => {
  const { readFileSync } = await import('node:fs')
  const ribbon = readFileSync(new URL('../src/components/layout/Ribbon.tsx', import.meta.url), 'utf8')
  assert.match(ribbon, /faceLayout\(g\.shown\)/)
  assert.match(ribbon, /grid-cols-4/, 'tiles, not a list')
})

// Varun 2026-12-15: "sketching tools need to scroll horizontally ... no
// horizontal scrolls please .. make sure everything is available in single
// screen". When a tab does not fit, each group keeps fewer small buttons on
// the face (the rest move to its arrow) until it fits; everything stays one
// click away.
test('a group keeps its first tools on the face and the rest go to its arrow when space runs out', async () => {
  const { capFace, menuBeyondFace } = await import('../src/lib/commands/group-menu.ts')
  const shown = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']
  assert.deepEqual(capFace(shown, 99), shown, 'room for all')
  assert.deepEqual(capFace(shown, 3), ['a', 'b', 'c', 'd', 'e'], 'two large and three small')
  assert.deepEqual(capFace(shown, 0), ['a', 'b'], 'just the two large')
  assert.deepEqual(capFace(shown, -1), ['a'], 'at the narrowest, one')
  assert.deepEqual(capFace(['a', 'b', 'c'], 0), ['a', 'b'], 'a short group shrinks too')
  // What leaves the face is in the arrow.
  const g = { label: 'Draw', shown: capFace(shown, 1), menu: [{ ids: shown }] }
  assert.deepEqual(menuBeyondFace(g), [{ ids: ['d', 'e', 'f', 'g', 'h'] }])
})

test('the ribbon fits its tabs to the screen instead of scrolling', async () => {
  const { readFileSync } = await import('node:fs')
  const ribbon = readFileSync(new URL('../src/components/layout/Ribbon.tsx', import.meta.url), 'utf8')
  assert.match(ribbon, /capFace\(g\.shown, cap\)/)
  assert.match(ribbon, /scrollWidth > .*clientWidth/)
  assert.doesNotMatch(ribbon, /overflow-x-auto/, 'no sideways scroll')
})
