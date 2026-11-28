// Run: node --experimental-strip-types --test test/sketch-guards.test.mjs
//
// The concept board's rules are code, not advice (Varun 2026-11-28: "this is
// deterministic software"). These guards fail the build when a change breaks
// one, whoever -- or whatever agent -- made it:
//
//  1. A concept never looks like a certified part: the concept card uses no
//     certificate rows, no tick, no pass colour, and every chip and shell on
//     it is the neutral accent.
//  2. One WebGL context per role: only the shared card renderer, the
//     viewport and the sign-in hero create a renderer. Chrome keeps about 16
//     live contexts and drops the oldest -- the viewport's -- so a card that
//     made its own would blank the model.
//
// Each guard runs its detector on a known violation first (the control), so
// a detector that silently matches nothing cannot pass.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, dirname, relative, sep } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const src = join(root, 'src')

/** Everything on a concept card that would read as a certified result. */
function certifiedLooks(source) {
  const found = []
  const rules = [
    [/\bCertRows?\b/, 'certificate rows (CertRow/CertRows)'],
    [/\bClaimBadge\b|\bClaim\b\s*[,}]/, 'a certificate claim (Claim/ClaimBadge)'],
    [/\bCheck\b\s*[,}]|<Check\b/, 'a tick icon (Check)'],
    [/emerald/, 'the pass colour (emerald)'],
    [/accent=["'{]\s*["']?(pass|fail|warn|info)\b/, 'a non-neutral accent'],
    [/accent:\s*["'](pass|fail|warn|info)["']/, 'a non-neutral accent'],
  ]
  for (const [re, what] of rules) if (re.test(source)) found.push(what)
  return found
}

test('control: the certified-look detector flags a card that borrows the certificate style', () => {
  const offender = `import { CardShell, CertRow, Chip } from './card-chrome'
    <CardShell accent="pass" />  <Chip accent="pass">sound</Chip>
    <span className="text-emerald-400" />`
  const found = certifiedLooks(offender)
  assert.ok(found.includes('certificate rows (CertRow/CertRows)'), found.join('; '))
  assert.ok(found.includes('the pass colour (emerald)'), found.join('; '))
  assert.ok(found.includes('a non-neutral accent'), found.join('; '))
})

test('a concept card never looks like a certified part', () => {
  const card = readFileSync(join(src, 'components', 'panels', 'cards', 'ConceptCard.tsx'), 'utf8')
  assert.deepEqual(certifiedLooks(card), [], 'ConceptCard.tsx must keep the neutral, uncertified look')
  assert.ok(/CONCEPT/.test(card), 'and it carries the CONCEPT label')
})

/** Every .ts/.tsx file under `dir`. */
function sources(dir) {
  const out = []
  for (const name of readdirSync(dir)) {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) out.push(...sources(p))
    else if (/\.(ts|tsx)$/.test(name)) out.push(p)
  }
  return out
}

/** The source with its comments removed: a doc comment that says "lives inside
 *  the R3F `<Canvas>`" does not create one. */
function withoutComments(source) {
  return source.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:"'`])\/\/.*$/gm, '$1')
}

/** Does this source create a WebGL renderer (three directly, or R3F's Canvas)? */
function makesRenderer(source) {
  const code = withoutComments(source)
  return /new\s+(THREE\.)?WebGLRenderer\s*\(/.test(code) || /<Canvas[\s>]/.test(code)
}

/** The only files allowed to own a WebGL context. */
const RENDERER_OWNERS = new Set([
  ['lib', 'concept-renderer.ts'].join(sep), // the one shared renderer every card draws through
  ['components', 'viewport', 'CADViewport.tsx'].join(sep), // the model
  ['components', 'SignInHero.tsx'].join(sep), // sign-in screen only; never beside the workspace
])

test('control: the renderer detector sees three, R3F and a bare canvas tag', () => {
  assert.equal(makesRenderer('const r = new THREE.WebGLRenderer({ alpha: true })'), true)
  assert.equal(makesRenderer('const r = new WebGLRenderer()'), true)
  assert.equal(makesRenderer('return <Canvas camera={cam}>'), true)
  assert.equal(makesRenderer('// the shared WebGLRenderer draws this card'), false)
  assert.equal(makesRenderer('/** Renders inside the R3F `<Canvas>` scene graph */'), false)
  assert.equal(makesRenderer('// new THREE.WebGLRenderer() is not allowed here'), false)
})

test('only the shared card renderer, the viewport and the sign-in hero create a WebGL renderer', () => {
  const owners = sources(src)
    .filter((p) => makesRenderer(readFileSync(p, 'utf8')))
    .map((p) => relative(src, p))
  const strays = owners.filter((p) => !RENDERER_OWNERS.has(p))
  assert.deepEqual(strays, [], 'a new renderer must draw through lib/concept-renderer.ts instead')
  for (const owner of RENDERER_OWNERS) {
    assert.ok(owners.includes(owner), `${owner} is listed as a renderer owner but no longer creates one -- update the list`)
  }
})
