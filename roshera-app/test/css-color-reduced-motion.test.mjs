// Run: node --experimental-strip-types --test test/css-color-reduced-motion.test.mjs
//
// Found 2026-12-21 (Blackboard round B3): under prefers-reduced-motion the
// part sketch on the turn header and the Part card drew as a solid ink blob.
// Cause: index.css, for reduced motion, gives EVERY property of every element
// a 0.01 ms transition (`transition-duration: 0.01ms !important`, with the
// default `transition-property: all`). `resolveCssVar` reads a theme colour by
// setting `color: var(--x)` on one probe element and reading the computed
// colour straight back -- mid-transition, which still reports the PREVIOUS
// colour. `sketchColors()` reads --foreground, then --background: the paper
// came back as the ink, and the whole thumbnail printed in ink.
//
// The app's tests run in node with no DOM and no WebGL, so a rendered
// thumbnail cannot be measured here (the live check is in
// .scratch-blackboard/b3/sketch-blob.log). This models the one browser rule
// that caused it -- a probe whose transitions are on reports the colour it
// had before -- and holds `resolveCssVar` to reading the colour asked for.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const VARS = { '--foreground': 'rgb(19, 32, 46)', '--background': 'rgb(243, 246, 249)', '--caution': 'rgb(148, 100, 20)' }

function fakeStyle() {
  const props = {}
  const prio = {}
  return new Proxy(
    {
      setProperty(name, value, priority = '') {
        props[name] = value
        prio[name] = priority
      },
      getPropertyValue: (name) => props[name] ?? '',
      getPropertyPriority: (name) => prio[name] ?? '',
    },
    {
      get(t, k) {
        if (k in t) return t[k]
        return props[String(k).replace(/[A-Z]/g, (c) => '-' + c.toLowerCase())] ?? ''
      },
      set(_t, k, v) {
        props[String(k).replace(/[A-Z]/g, (c) => '-' + c.toLowerCase())] = v
        return true
      },
    },
  )
}

/** The browser under the reduced-motion rule: a colour change transitions
 *  unless the element's own style turns transitions off with !important. */
function installReducedMotionDom() {
  const shown = new WeakMap()
  const el = (tag) => ({ tagName: tag, style: fakeStyle(), getContext: () => null })
  const root = el('html')
  globalThis.document = { createElement: el, body: { appendChild() {} }, documentElement: root }
  globalThis.getComputedStyle = (e) => {
    if (e === root) return { getPropertyValue: (v) => VARS[v] ?? '' }
    const asked = /^var\((--[a-z-]+)\)$/.exec(e.style.color)?.[1]
    const target = asked ? VARS[asked] : 'rgb(0, 0, 0)'
    const off = e.style.getPropertyValue('transition-property') === 'none' && e.style.getPropertyPriority('transition-property') === 'important'
    const before = shown.get(e) ?? 'rgb(0, 0, 0)'
    shown.set(e, target)
    return { color: off ? target : before }
  }
}

test('under reduced motion, each theme colour reads as itself, not the one read before it', async () => {
  installReducedMotionDom()
  const { resolveCssVar } = await import('../src/lib/css-color.ts')
  // Each read must give the colour of the variable named, whatever was read before it.
  const bytes = (c) => [c.r, c.g, c.b].map((x) => Math.round(x * 255)).join(', ')
  const same = (v) => `rgb(${bytes(resolveCssVar(v).color)})` === VARS[v]
  assert.ok(same('--foreground'), 'the ink is the foreground')
  assert.ok(same('--background'), 'the paper came back as the ink: the sketch prints as a solid blob')
  assert.ok(same('--caution'), 'the accent is the caution colour')
  assert.ok(same('--background'), 'a second read of the paper is still the paper')
})
