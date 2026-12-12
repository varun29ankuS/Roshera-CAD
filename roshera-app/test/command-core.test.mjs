// Run: node --experimental-strip-types --test test/command-core.test.mjs
//
// U1 (vault specs/2026-12-12-command-registry-u1.md): one command registry
// every surface and the agent read. Mapped 2026-12-12: no registry existed --
// undo had two implementations, part delete three, export three wrappers,
// pick modes five definitions; the toolbar advertised "M" for Measure that
// nothing bound. This is the registry's pure core: shortcuts, where a command
// applies, why it is unavailable, and the palette's ranking.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  availability,
  commandForKey,
  formatShortcut,
  matchesShortcut,
  parseShortcut,
  rankCommand,
  shortcutClashes,
} from '../src/lib/commands/core.ts'

const key = (k, mods = {}) => ({
  key: k,
  code: mods.code ?? (/^[0-9]$/.test(k) ? `Digit${k}` : /^[a-z]$/i.test(k) ? `Key${k.toUpperCase()}` : k),
  ctrlKey: !!mods.ctrl,
  metaKey: !!mods.meta,
  shiftKey: !!mods.shift,
  altKey: !!mods.alt,
})

const cmd = (id, o = {}) => ({ id, label: o.label ?? id, group: o.group ?? 'Edit', where: o.where ?? ['part'], shortcuts: o.shortcuts, available: o.available, run: () => undefined })

test('shortcuts parse into one chord and print back the same way', () => {
  for (const s of ['Ctrl+Z', 'Ctrl+Shift+Z', 'Shift+1', 'K', 'Del', 'Esc', 'Numpad1', 'Ctrl+Numpad1', 'F']) {
    assert.equal(formatShortcut(parseShortcut(s)), s, s)
  }
  assert.throws(() => parseShortcut('Ctrl+'), /shortcut/)
  assert.throws(() => parseShortcut('Hyper+Z'), /shortcut/)
})

test('a chord matches only its own key press', () => {
  const undo = parseShortcut('Ctrl+Z')
  assert.ok(matchesShortcut(undo, key('z', { ctrl: true })))
  assert.ok(matchesShortcut(undo, key('z', { meta: true })), 'Cmd counts as Ctrl')
  assert.ok(!matchesShortcut(undo, key('z', { ctrl: true, shift: true })), 'Ctrl+Shift+Z is redo')
  assert.ok(!matchesShortcut(undo, key('z')))
  assert.ok(matchesShortcut(parseShortcut('Ctrl+Shift+Z'), key('Z', { ctrl: true, shift: true })))
  // Shift+digit is read from the physical key: with Shift held the key is a
  // punctuation mark that depends on the keyboard layout.
  assert.ok(matchesShortcut(parseShortcut('Shift+1'), { ...key('!', { shift: true }), code: 'Digit1' }))
  assert.ok(!matchesShortcut(parseShortcut('1'), { ...key('!', { shift: true }), code: 'Digit1' }), 'Shift+1 is not 1')
  assert.ok(matchesShortcut(parseShortcut('1'), key('1')))
  // The numpad is its own key, not the top row's digit.
  assert.ok(matchesShortcut(parseShortcut('Numpad1'), { ...key('1'), code: 'Numpad1' }))
  assert.ok(!matchesShortcut(parseShortcut('1'), { ...key('1'), code: 'Numpad1' }))
  assert.ok(matchesShortcut(parseShortcut('Del'), key('Delete')))
  assert.ok(matchesShortcut(parseShortcut('Esc'), key('Escape')))
})

test('a key finds the command for where you are, and nothing elsewhere', () => {
  const defs = [
    cmd('tool.rotate', { shortcuts: ['R'], where: ['part', 'assembly'] }),
    cmd('sketch.rectangle', { shortcuts: ['R'], where: ['sketch'] }),
    cmd('edit.undo', { shortcuts: ['Ctrl+Z'], where: ['part', 'drawing'] }),
  ]
  assert.equal(commandForKey(defs, 'part', key('r'))?.id, 'tool.rotate')
  assert.equal(commandForKey(defs, 'sketch', key('r'))?.id, 'sketch.rectangle')
  assert.equal(commandForKey(defs, 'drawing', key('r')), null)
  assert.equal(commandForKey(defs, 'drawing', key('z', { ctrl: true }))?.id, 'edit.undo')
})

test('no two commands in one place share a key', () => {
  const fine = [cmd('a', { shortcuts: ['R'], where: ['part'] }), cmd('b', { shortcuts: ['R'], where: ['sketch'] })]
  assert.deepEqual(shortcutClashes(fine), [])
  const clash = [cmd('a', { shortcuts: ['R'], where: ['part'] }), cmd('b', { shortcuts: ['R'], where: ['part', 'sketch'] })]
  assert.deepEqual(shortcutClashes(clash), ['R in part: a, b'])
  const sameCommandTwice = [cmd('a', { shortcuts: ['Del', 'Del'] })]
  assert.deepEqual(shortcutClashes(sameCommandTwice), ['Del in part: a, a'])
})

test('a command says why it is unavailable, in plain words, or nothing', () => {
  const del = cmd('edit.delete', { available: (s) => (s.selectedParts === 0 ? 'Select a part to delete' : null) })
  assert.equal(availability(del, { context: 'part', selectedParts: 0 }), 'Select a part to delete')
  assert.equal(availability(del, { context: 'part', selectedParts: 2 }), null)
  assert.equal(availability(cmd('x'), { context: 'part', selectedParts: 0 }), null, 'no rule: always available')
  // Outside the places it applies, it says where it does.
  assert.equal(availability(del, { context: 'drawing', selectedParts: 2 }), 'Not in the Drawing workspace: works in Part')
  assert.equal(availability(cmd('y', { where: ['part', 'assembly'] }), { context: 'sketch', selectedParts: 0 }), 'Not while sketching: works in Part, Assembly')
})

test('the palette ranks a prefix above a substring above a subsequence', () => {
  const undo = cmd('edit.undo', { label: 'Undo', group: 'Edit' })
  const front = cmd('view.front', { label: 'View: Front', group: 'View' })
  assert.ok(rankCommand(undo, 'und') > rankCommand(front, 'und'))
  assert.ok(rankCommand(front, 'front') > 0)
  assert.ok(rankCommand(front, 'vfr') > 0, 'subsequence')
  assert.equal(rankCommand(front, 'zzz'), 0)
  assert.equal(rankCommand(undo, ''), 1)
  const kw = { ...cmd('file.new'), label: 'New document', keywords: ['fresh'] }
  assert.ok(rankCommand(kw, 'fresh') > 0, 'keywords count')
})
