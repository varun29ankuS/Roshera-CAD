// Run: node --experimental-strip-types --test test/typing-target.test.mjs
//
// The scene's single-key shortcuts stay out of form controls: a key pressed
// in a text field, a text area, an editable region or a drop-down belongs to
// that control.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const { isTypingTarget } = await import('../src/lib/typing-target.ts')

test('text fields, text areas and editable regions keep their keys', () => {
  assert.equal(isTypingTarget({ tagName: 'INPUT' }), true)
  assert.equal(isTypingTarget({ tagName: 'TEXTAREA' }), true)
  assert.equal(isTypingTarget({ tagName: 'DIV', isContentEditable: true }), true)
})

test('a focused drop-down keeps its keys too', () => {
  assert.equal(isTypingTarget({ tagName: 'SELECT' }), true)
})

test('the canvas, the page and buttons do not', () => {
  assert.equal(isTypingTarget({ tagName: 'CANVAS' }), false)
  assert.equal(isTypingTarget({ tagName: 'BODY' }), false)
  assert.equal(isTypingTarget({ tagName: 'BUTTON' }), false)
  assert.equal(isTypingTarget(null), false)
})

test('the shortcut handler asks this, not its own list', () => {
  const root = join(dirname(fileURLToPath(import.meta.url)), '..')
  const src = readFileSync(join(root, 'src', 'lib', 'shortcuts.ts'), 'utf8')
  assert.match(src, /isTypingTarget\(/)
  assert.doesNotMatch(src, /target\.tagName === 'TEXTAREA'/)
})
