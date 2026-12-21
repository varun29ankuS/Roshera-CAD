// Run: node --experimental-strip-types --test test/context-menu-focus.test.mjs
//
// Found 2026-12-21 (Blackboard round B3): under prefers-reduced-motion a
// right-click menu opened with the focus left on the page, so Enter and the
// menu's keys did nothing. The menu was measured at `visibility: hidden` and
// then shown; index.css gives every property a 0.01 ms transition under
// reduced motion, a visibility mid-transition still computes as hidden, and
// focus() on an item inside a hidden box does nothing.
//
// The app's tests run in node with no DOM and no React renderer (no jsdom in
// the project), so the menu itself cannot be mounted here, and Enter running
// the focused item is the browser's own button activation, which only a real
// browser does (checked live: .scratch-blackboard/b3/anim.log). What CAN be
// held here is the step that broke: `showMenuAndFocus` (lib/menu-show.ts, the
// menu's layout effect) against a model of that browser rule -- a box whose
// visibility changed this frame still computes as it was.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { menuHiddenStyle, showMenuAndFocus } = await import('../src/lib/menu-show.ts')

function reducedMotionMenu() {
  const focused = []
  const style = Object.fromEntries(Object.entries(menuHiddenStyle(10, 20)).map(([k, v]) => [k, String(v)]))
  const shownVisibility = style.visibility ?? 'visible' // what the browser computes this frame
  const items = [
    { disabled: true, focus: () => focused.push('greyed') },
    {
      disabled: false,
      // focus() does nothing inside a box that still computes as hidden.
      focus: () => { if (shownVisibility !== 'hidden') focused.push('first enabled') },
    },
  ]
  const el = {
    style,
    getBoundingClientRect: () => ({ width: 170, height: 120 }),
    querySelector: (sel) => (sel === '[role="menuitem"]:not(:disabled)' ? items.find((i) => !i.disabled) : null),
  }
  return { el, focused, style }
}

test('the menu opens with its first enabled item focused, under reduced motion', () => {
  const { el, focused, style } = reducedMotionMenu()
  showMenuAndFocus(el, 10, 20, 1280, 900)
  assert.deepEqual(focused, ['first enabled'])
  assert.equal(style.opacity, '1')
  assert.notEqual(style.visibility, 'hidden')
})

test('the menu still flips inward at the window edge', () => {
  const { el, style } = reducedMotionMenu()
  showMenuAndFocus(el, 1250, 880, 1280, 900)
  assert.equal(style.left, `${1250 - 170}px`)
  assert.equal(style.top, `${880 - 120}px`)
})
