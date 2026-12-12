// Run: node --experimental-strip-types --test test/command-catalog.test.mjs
//
// U1 slice 1 (vault specs/2026-12-12-command-registry-u1.md): the app's
// commands, once. These tests read the REAL catalogue: no key means two
// things in one place, every key a menu prints works, the Drawing workspace
// and the sketch keep their keys to themselves, and the surfaces already
// generated from the registry carry no action of their own (the ratchet).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { availability, commandForKey, parseShortcut, shortcutClashes } from '../src/lib/commands/core.ts'
import { CATALOG, shortcutOf } from '../src/lib/commands/catalog.ts'

const here = dirname(fileURLToPath(import.meta.url))
const src = join(here, '..', 'src')
const read = (...p) => readFileSync(join(src, ...p), 'utf8').replace(/\r\n/g, '\n')

/** The key press a chord stands for. */
function pressOf(chord) {
  const k = chord.key
  const code = /^[0-9]$/.test(k) ? `Digit${k}` : k.startsWith('Numpad') ? k : /^[a-z]$/.test(k) ? `Key${k.toUpperCase()}` : k
  const key = k.startsWith('Numpad') ? k.slice('Numpad'.length) : k
  return { key, code, ctrlKey: chord.ctrl, metaKey: false, shiftKey: chord.shift, altKey: chord.alt }
}

test('every command has its own id', () => {
  const ids = CATALOG.map((c) => c.id)
  assert.equal(new Set(ids).size, ids.length)
})

test('no key means two commands in one place', () => {
  assert.deepEqual(shortcutClashes(CATALOG), [])
})

test('every key a menu prints runs that command, wherever the command applies', () => {
  for (const c of CATALOG) {
    for (const s of c.shortcuts ?? []) {
      for (const where of c.where) {
        assert.equal(commandForKey(CATALOG, where, pressOf(parseShortcut(s)))?.id, c.id, `${s} in ${where}`)
      }
    }
  }
})

test("from the Drawing workspace only the document's undo and redo reach (and the palette)", () => {
  // Delete pressed on a drawing view once also deleted the parts selected in
  // the parked scene (2026-11-26).
  const keyed = CATALOG.filter((c) => c.where.includes('drawing') && c.shortcuts?.length).map((c) => c.id).sort()
  assert.deepEqual(keyed, ['edit.redo', 'edit.undo', 'palette.open'])
})

test("while sketching the sketch's keys are its own: only the palette's reaches", () => {
  // The older sketch panel's 1/2/3, Delete and Esc used to ALSO change the
  // pick mode, delete the selected parts and deselect.
  const keyed = CATALOG.filter((c) => c.where.includes('sketch') && c.shortcuts?.length).map((c) => c.id)
  assert.deepEqual(keyed, ['palette.open'])
})

test('a command that cannot run says why, in plain words', () => {
  const at = (context, selectedParts, parts) => ({ context, selectedParts, parts })
  const entry = (id) => CATALOG.find((c) => c.id === id)
  assert.equal(availability(entry('edit.delete'), at('part', 0, 3)), 'Select a part first')
  assert.equal(availability(entry('edit.delete'), at('part', 1, 3)), null)
  assert.equal(availability(entry('file.export.step'), at('part', 0, 0)), 'This document has no parts yet')
  assert.equal(availability(entry('view.focus'), at('part', 0, 2)), 'Select a part first')
  assert.match(availability(entry('edit.delete'), at('drawing', 1, 3)), /^Not in the Drawing workspace/)
  assert.match(availability(entry('sketch.new'), at('sketch', 0, 0)), /^Not while sketching/)
  assert.equal(shortcutOf('edit.undo'), 'Ctrl+Z')
})

// ── The ratchet: generated surfaces carry no action of their own ─────────

test('the palette lists the registry and runs through it', () => {
  const palette = read('components', 'CommandPalette.tsx')
  assert.match(palette, /CATALOG\.map/)
  assert.match(palette, /runCommand\(row\.cmd\.id\)/)
  assert.doesNotMatch(palette, /\brun: \(\)/, 'no action defined in the palette')
  assert.match(palette, /aria-disabled=\{s\.reason !== null \|\| undefined\}/, 'unavailable rows say why, not a native disabled')
})

test('the keys are the registry\'s: one dispatcher, no hand-written switch', () => {
  const keys = read('lib', 'shortcuts.ts')
  assert.match(keys, /commandForKey\(CATALOG, appState\(\)\.context, e\)/)
  assert.doesNotMatch(keys, /switch \(e\.key/)
})

test('the menubar is the registry\'s', () => {
  const bar = read('components', 'layout', 'TopBar.tsx')
  const menus = bar.slice(bar.indexOf('<Menubar '), bar.indexOf('</Menubar>'))
  assert.doesNotMatch(menus, /onClick=/, 'every item is a CommandMenuItem')
  assert.match(menus, /<CommandMenuItem id="edit\.undo" \/>/)
})

function sources(dir) {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) return sources(p)
    return /\.(ts|tsx)$/.test(name) ? [p] : []
  })
}

test('undo, export and import each exist once', () => {
  const files = sources(src).map((p) => [p.slice(src.length + 1).replace(/\\/g, '/'), readFileSync(p, 'utf8')])
  const where = (re) => files.filter(([, text]) => re.test(text)).map(([p]) => p).sort()
  assert.deepEqual(where(/\/api\/timeline\/\$\{action\}|\/api\/timeline\/undo|\/api\/timeline\/redo/), ['lib/history.ts'], 'one undo/redo')
  assert.deepEqual(where(/exportSceneAs\(/), ['lib/commands/app.ts', 'lib/export-api.ts'], 'one export')
  assert.deepEqual(where(/dispatchEvent\(new (Custom)?Event\('roshera:open-step-import'/), ['lib/commands/app.ts'], 'one import')
})

// ── Slice 2a: the model tools are registry commands ────────────────────

test('a tool that acts at once says what it needs before it is clicked', () => {
  const at = (o) => ({ context: 'part', selectedParts: 0, parts: 3, facesPicked: 0, ...o })
  const entry = (id) => CATALOG.find((c) => c.id === id)
  // They used to check after the click and post a Blackboard line.
  assert.equal(availability(entry('boolean.union'), at({ selectedParts: 1 })), 'Select two parts (Shift-click the second)')
  assert.equal(availability(entry('boolean.union'), at({ selectedParts: 2 })), null)
  assert.match(availability(entry('inspect.measure'), at({ facesPicked: 1 })), /^Pick two faces/)
  assert.equal(availability(entry('inspect.measure'), at({ facesPicked: 2 })), null)
  assert.equal(availability(entry('inspect.mass'), at({ selectedParts: 0 })), 'Select one part')
  assert.match(availability(entry('inspect.interference'), at({ selectedParts: 1 })), /two or more parts/)
  // A tool panel asks for its own picks and applies only when they are made:
  // opening it needs nothing selected.
  for (const id of ['model.fillet', 'model.fillet-variable', 'model.chamfer', 'model.shell', 'model.extrude']) {
    assert.equal(availability(entry(id), at({})), null, id)
  }
})

test('M measures in the part (the old rail printed it; nothing bound it)', () => {
  assert.equal(shortcutOf('inspect.measure'), 'M')
})

test('the old rail runs the registry: no action of its own, no second copy of a tool', () => {
  const rail = read('components', 'layout', 'ToolBar.tsx')
  // Every item's action (the `ToolItem` type's `action: () => void` is not one).
  const actions = (rail.match(/action: \(\) => [^\n]+/g) ?? []).filter((a) => a.trim() !== 'action: () => void')
  assert.ok(actions.length > 20)
  for (const a of actions) assert.match(a, /runCommand\(['`]/, a)
  assert.doesNotMatch(rail, /sendDirect\w+\(/)
  assert.doesNotMatch(rail, /<ModifyDialog\b/, 'one modify panel, mounted for the app')
})

test('a refused create is reported, never re-asked of a language model', () => {
  const actions = read('lib', 'model-actions.ts')
  assert.doesNotMatch(actions, /processBlackboardMessage/)
  assert.match(actions, /Could not create the \$\{shapeType\}/)
})

test('the modify tool panel is mounted once, inside the viewport slots it shows in', () => {
  // Mounted outside them it rendered nothing: Fillet switched to edge picking
  // with no panel on screen (seen live 2026-12-12).
  const app = read('App.tsx')
  const host = app.indexOf('<ModifyDialogHost />')
  assert.ok(host > app.indexOf('<OverlaySlotsContext.Provider value={slots}>'), 'after the slots open')
  assert.ok(host < app.indexOf('</OverlaySlotsContext.Provider>'), 'before they close')
  assert.equal(app.split('<ModifyDialogHost />').length - 1, 1, 'once')
})
