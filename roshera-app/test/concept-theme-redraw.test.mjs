// Run: node --experimental-strip-types --test test/concept-theme-redraw.test.mjs
//
// A concept sketch takes its ink and paper from the theme's CSS colours when
// it draws (sketchColors()). Switching light/dark changes those colours but
// not the card's props, so the sketch must redraw on the theme itself, or
// every card on the board keeps the old theme's ink until it is dragged.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const card = readFileSync(join(root, 'src', 'components', 'panels', 'cards', 'ConceptCard.tsx'), 'utf8')

/** The body of ConceptSketch, up to the next top-level function. */
function sketchBody(src) {
  const start = src.indexOf('function ConceptSketch(')
  assert.ok(start >= 0, 'ConceptSketch exists')
  const next = src.indexOf('\nfunction ', start + 1)
  return src.slice(start, next < 0 ? undefined : next)
}

test('the sketch reads its colours from the theme when it draws', () => {
  assert.match(sketchBody(card), /sketchColors\(/)
})

test('the sketch subscribes to the theme and redraws when it changes', () => {
  const body = sketchBody(card)
  assert.match(body, /useThemeStore\(\s*\(s\)\s*=>\s*s\.theme\s*\)/, 'subscribes to the theme')
  const effect = body.match(/useEffect\(\(\) => \{\s*draw\(\)\s*\}, \[([^\]]*)\]\)/)
  assert.ok(effect, 'an effect draws the sketch')
  assert.match(effect[1], /\btheme\b/, `the drawing effect re-runs on the theme: [${effect[1]}]`)
})
