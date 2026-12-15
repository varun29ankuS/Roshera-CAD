// Run: node --experimental-strip-types --test test/tool-feedback.test.mjs
//
// Varun 2026-12-15: "whats the visual feedback for the user?" Picking Fillet
// opened its panel, but the ribbon's Fillet button did not stay pressed --
// nothing on the ribbon said which tool you were in. A tool's button shows
// pressed while its panel is open.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { commandOfTool, TOOL_COMMANDS } from '../src/lib/commands/tool-commands.ts'

test('every tool a ribbon command opens maps back to that command', () => {
  const app = readFileSync(new URL('../src/lib/commands/app.ts', import.meta.url), 'utf8')
  const pairs = [...app.matchAll(/'([a-z.-]+)': \(\) => openTool\('([a-z-]+)'/g)].map((m) => [m[1], m[2]])
  assert.ok(pairs.length >= 12, `found ${pairs.length}`)
  for (const [command, tool] of pairs) assert.equal(commandOfTool(tool), command, `${tool} -> ${command}`)
  assert.equal(Object.keys(TOOL_COMMANDS).length, pairs.length, 'no tool left unmapped, none extra')
})

test('the ribbon shows the open tool pressed', () => {
  const ui = readFileSync(new URL('../src/components/commands/command-ui.tsx', import.meta.url), 'utf8')
  assert.match(ui, /commandOfTool\(openToolId\) === id/)
  assert.equal(commandOfTool(null), null)
})

// One prompt, not two: with a tool open its panel already says what to pick
// ("Pick one or more edges of one part"), and the viewport's banner repeated
// it in capitals ("EDGE MODE  CLICK AN EDGE TO SELECT  PRESS 1 TO EXIT").
// The banner stands aside for a tool, and otherwise reads in plain words.
test('the picking banner stands aside for an open tool, and speaks plainly', () => {
  const vp = readFileSync(new URL('../src/components/viewport/CADViewport.tsx', import.meta.url), 'utf8')
  const banner = vp.slice(vp.indexOf('function ModeBanner()'), vp.indexOf('function MatePickHintBanner()'))
  assert.match(banner, /if \(selectionMode === 'object' \|\| toolOpen\) return null/)
  assert.doesNotMatch(banner, /uppercase/)
  assert.doesNotMatch(banner, /animate-pulse/, 'mechanical motion: no soft pulsing')
  assert.match(banner, /Picking edges/)
})
