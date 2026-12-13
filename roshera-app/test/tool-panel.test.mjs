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
  assert.match(arrow, /openTool\('press-pull', texts\)/, 'the first drag opens Press pull with the dragged distance')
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

test('every tool previews through the kernel, and one ghost draws it', () => {
  const tools = read('lib', 'tools', 'tools.ts')
  // Every tool that changes geometry previews; New sketch only opens a sketch.
  const ids = ['extrude', 'press-pull', 'fillet', 'fillet-variable', 'fillet-linear', 'fillet-stations', 'chamfer', 'shell', 'mirror', 'pattern-linear', 'pattern-circular']
  for (const id of ids) {
    const at = tools.indexOf(`  ${/-/.test(id) ? `'${id}'` : id}: {`)
    assert.ok(at > 0, id)
    const def = tools.slice(at, tools.indexOf('    commit:', at))
    assert.match(def, /preview: \(v, signal\) =>/, `${id} previews`)
  }
  assert.match(tools, /useToolStore\.getState\(\)\.setPreview\(null\)\s*\n\s*useToolStore\.getState\(\)\.setStatus\('idle', err/, 'a refused preview drops its ghost and shows the reason')
  assert.match(tools, /if \(s\.error\) return s\.error/, 'OK is off while the preview is refused')
  assert.doesNotMatch(read('components', 'viewport', 'ExtrudeGizmo.tsx'), /meshStandardMaterial[\s\S]*opacity=\{0\.35\}/, 'the arrow draws no ghost of its own')
  assert.match(read('components', 'viewport', 'CADViewport.tsx'), /<ToolGhost \/>/)
  // The preview follows the picks, not only the typing.
  assert.match(read('components', 'tools', 'ToolPanel.tsx'), /schedulePreview\(\)\s*\n\s*\}, \[id, target, selected, picks\]\)/)
})

test('New sketch asks for its plane; a plane chosen or a face picked starts it, with no OK', () => {
  // SolidCraft 0.62 study steps 7-8: the pick starts the sketch.
  assert.match(read('lib', 'commands', 'app.ts'), /'sketch\.new': \(\) => openTool\('new-sketch'\)/)
  const tools = read('lib', 'tools', 'tools.ts')
  const def = tools.slice(tools.indexOf("  'new-sketch': {"), tools.indexOf('  extrude: {'))
  assert.match(def, /startsOnChoice: true/)
  assert.match(def, /autoCommit: \(\) => pickedFace\(\) !== null/)
  assert.match(def, /setCameraPreset\(VIEW_OF/, 'the camera turns to face a standard plane')
  assert.match(def, /setCameraView\(\{ direction: normal, up: w \}\)/, 'and to face a picked face')
  const panel = read('components', 'tools', 'ToolPanel.tsx')
  assert.match(panel, /if \(TOOLS\[id\]\.autoCommit\?\.\(\)\) \{\s*void commitTool\(\)/)
  assert.match(panel, /onChoose=\{def\.startsOnChoice \? \(\) => void commitTool\(\) : undefined\}/)
})

test('Finish keeps the sketch; a build chosen at Finish is made from the kept sketch', () => {
  const bench = read('stores', 'sketch-bench-store.ts')
  const complete = bench.slice(bench.indexOf('    complete: async () => {'))
  assert.match(complete, /const \{ sequence \} = await csketchApi\.finish\(sketchId, \{ plane \}\)/)
  assert.ok(complete.indexOf('csketchApi.finish(') < complete.indexOf('csketchApi.extrude('), 'kept first, built after')
  assert.equal((complete.match(/from_sketch: sequence/g) ?? []).length, 2, 'the extrude and the revolve name the sketch')
  assert.match(bench, /finish: \{ op: 'sketch', distance: 10, angle: 360 \}/, 'Finish alone is the default')
})

test('Extrude takes a finished sketch; Press pull pushes or pulls a face (Q)', () => {
  const tools = read('lib', 'tools', 'tools.ts')
  const extrude = tools.slice(tools.indexOf('  extrude: {'), tools.indexOf("  'press-pull': {"))
  assert.match(extrude, /csketchApi\.extrudeSketch\(bodies\.sketchExtrude\(/)
  assert.match(extrude, /PREVIEW_OP\.sketchExtrude/)
  assert.match(extrude, /Finish a sketch with a closed outline first/)
  const press = tools.slice(tools.indexOf("  'press-pull': {"))
  assert.match(press.slice(0, 1500), /commitFaceExtrude/)
  assert.match(read('lib', 'commands', 'catalog.ts'), /id: 'model\.press-pull', label: 'Press pull', group: 'Modify', where: PART, shortcuts: \['Q'\]/)
})

test('a finished sketch is edited like a feature, and New sketch leaves the pick mode as it found it', () => {
  // Seen live 2026-12-13: the face-pick banner stayed on after New sketch, and
  // a finished sketch in the history offered no way to edit it.
  assert.match(read('components', 'panels', 'FeatureEditPanel.tsx'), /const SKETCH_FEATURES = new Set\(\['extrude', 'cut', 'boss', 'revolve', 'sketch'\]\)/)
  const tools = read('lib', 'tools', 'tools.ts')
  const def = tools.slice(tools.indexOf("  'new-sketch': {"), tools.indexOf('  extrude: {'))
  assert.match(def, /onOpen: pickMode\('face'\),\s*\n\s*onClose: restorePick,/)
  // It runs on a choice: no preview line to speak of.
  assert.match(read('components', 'tools', 'ToolPanel.tsx'), /const line = def\.startsOnChoice\s*\n\s*\? needs/)
})

