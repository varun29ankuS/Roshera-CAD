// Run: node --experimental-strip-types --test test/tool-panel.test.mjs
//
// The tool panel, built once (step 1 of the parity build order, 2026-12-12;
// SolidCraft 0.62 study steps 12-16): one panel for every modelling tool, one
// value per field edited from the panel, the box on the model or a handle,
// and one preview loop. Before it, Extrude's panel and its arrow each ran a
// preview loop of their own, the arrow committed on release, and Mirror and
// the patterns ran with values fixed in code ('z', 6 / 'x', 15, 3 / 'xy').
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, existsSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isTypingTarget } from '../src/lib/typing-target.ts'

const here = dirname(fileURLToPath(import.meta.url))
const src = join(here, '..', 'src')
const read = (...p) => readFileSync(join(src, ...p), 'utf8').replace(/\r\n/g, '\n')

test('the commands open their tool; no value is fixed in code', () => {
  const app = read('lib', 'commands', 'app.ts')
  assert.match(app, /'model\.extrude': \(\) => openTool\('extrude'\)/)
  assert.match(app, /'pattern\.mirror': \(\) => openTool\('mirror'\)/)
  assert.match(app, /'pattern\.linear': \(\) => openTool\('pattern-linear'\)/)
  assert.match(app, /'pattern\.circular': \(\) => openTool\('pattern-circular'\)/)
  assert.doesNotMatch(app, /sendDirect(Mirror|LinearPattern|CircularPattern)\(/)
})

test('the arrow sets the tool\'s value: no preview or commit of its own', () => {
  const arrow = read('components', 'viewport', 'ExtrudeGizmo.tsx')
  assert.doesNotMatch(arrow, /previewFaceExtrude|commitFaceExtrude/, 'one preview loop and one commit, in lib/tools/tools.ts')
  assert.match(arrow, /openTool\('extrude', texts\)/, 'the first drag opens Extrude with the dragged distance')
  assert.match(arrow, /setToolText\('distance', texts\.distance\)/)
})

test('one panel for the tools: the Extrude panel of its own is gone', () => {
  assert.equal(existsSync(join(src, 'components', 'panels', 'ExtrudePanel.tsx')), false)
  assert.match(read('App.tsx'), /<ToolPanel \/>/)
  assert.match(read('components', 'viewport', 'CADViewport.tsx'), /<ToolValueBox \/>/)
})

test('the box on the model takes the keyboard, its text selected; Enter applies, Esc cancels', () => {
  const box = read('components', 'viewport', 'ToolValueBox.tsx')
  assert.match(box, /box\.focus\(\)\s*\n\s*box\.select\(\)/, 'typing replaces the value at once')
  const enter = box.slice(box.indexOf("e.key === 'Enter'"), box.indexOf("e.key === 'Escape'"))
  assert.match(enter, /e\.stopPropagation\(\)/)
  assert.match(enter, /void commitTool\(\)/)
  const esc = box.slice(box.indexOf("e.key === 'Escape'"))
  assert.match(esc.slice(0, 200), /e\.stopPropagation\(\)[\s\S]*closeTool\(\)/)
})

test('a focused value box types letters and digits; no shortcut fires', () => {
  // The key dispatcher leaves a focused field alone (lib/shortcuts.ts): an
  // input is a typing target, so "2" is a digit, never "Pick: Face".
  assert.equal(isTypingTarget({ tagName: 'INPUT', isContentEditable: false, getAttribute: () => null, type: 'text' }), true)
  assert.match(read('lib', 'shortcuts.ts'), /if \(!command\.whileTyping && isTypingTarget\(e\.target as HTMLElement\)\) return/)
})

test("the panel's OK says why it is off, never a native disabled", () => {
  const panel = read('components', 'tools', 'ToolPanel.tsx')
  assert.match(panel, /aria-disabled=\{blocker !== null \|\| undefined\}/)
  assert.doesNotMatch(panel, /[^-]disabled=\{/)
  assert.match(panel, /title=\{blocker \?\? undefined\}/)
})

test('a tool with no preview says so; it never draws a guess', () => {
  const tools = read('lib', 'tools', 'tools.ts')
  for (const id of ['mirror', 'pattern-linear', 'pattern-circular']) {
    const def = tools.slice(tools.indexOf(`${id === 'mirror' ? 'mirror' : `'${id}'`}: {`))
    assert.doesNotMatch(def.slice(0, def.indexOf('commit:')), /preview:/, `${id} has no preview yet`)
  }
  assert.match(read('components', 'tools', 'ToolPanel.tsx'), /No preview for this tool yet/)
})
