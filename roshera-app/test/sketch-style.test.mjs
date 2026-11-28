// Run: node --experimental-strip-types --test test/sketch-style.test.mjs
//
// THE SKETCH LOOK, ONE SOURCE (Varun 2026-11-27: the concept sketches are
// "the most aesthetic sketches you have ever done for me" -- and wanted in
// the main viewport too). lib/sketch-style.ts holds the pencil shading --
// three tones, hatching in the darker two, ink, the paper tone, the light,
// the stepped print -- and BOTH the concept cards' ray-marched shader and
// the viewport's Sketch display mode draw with it, so the look cannot drift.
// These pin the rules, the GLSL generated from them, and that neither
// renderer keeps a private copy.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const S = await import('../src/lib/sketch-style.ts')
const here = dirname(fileURLToPath(import.meta.url))
const src = (p) => readFileSync(join(here, '..', 'src', ...p.split('/')), 'utf8')

test('three tones: light (no hatch) above 0.62, one hatch above 0.3, crossed below', () => {
  assert.equal(S.sketchTone(0.9), 0)
  assert.equal(S.sketchTone(0.62), 1, 'the boundary falls into the middle tone, as in the shader (lam > 0.62)')
  assert.equal(S.sketchTone(0.5), 1)
  assert.equal(S.sketchTone(0.3), 2)
  assert.equal(S.sketchTone(0), 2)
})

test('hatching is a screen-space line pattern: one pixel of every `spacing`, along its slope', () => {
  // step(mod(x*slope + y, spacing), 1.0): ink when mod(...) <= 1.
  assert.equal(S.sketchHatch(0.5, 0.5, 5, 1), 1)
  assert.equal(S.sketchHatch(2.5, 0.5, 5, 1), 0)
  assert.equal(S.sketchHatch(5.5, 0.5, 5, 1), 1, 'repeats every spacing')
  // Opposite slope crosses it: the same pixel can be ink in one and paper in the other.
  assert.notEqual(S.sketchHatch(0.5, 1.5, 5, 1), S.sketchHatch(0.5, 1.5, 5, -1))
})

test('hatch ink per tone: none in the light, 0.55 in the middle and dark tones', () => {
  assert.equal(S.sketchShadeInk(0.9, 0.5, 0.5), 0)
  assert.equal(S.sketchShadeInk(0.5, 0.5, 0.5), 0.55)
  assert.equal(S.sketchShadeInk(0.5, 2.5, 0.5), 0, 'between the middle tone lines is paper')
})

test('the paper tone is a whisper of ink on the background; ink and warn pass through', () => {
  const p = S.sketchPalette([0.1, 0.1, 0.1], [1, 1, 1], [0.8, 0.5, 0.1])
  for (let i = 0; i < 3; i++) assert.ok(Math.abs(p.face[i] - (1 + (0.1 - 1) * S.SKETCH_PAPER_INK)) < 1e-12)
  assert.deepEqual(p.ink, [0.1, 0.1, 0.1])
  assert.deepEqual(p.warn, [0.8, 0.5, 0.1])
  // Dark theme: light ink on a dark ground -- the face is still mostly ground.
  const d = S.sketchPalette([0.9, 0.9, 0.9], [0.05, 0.05, 0.05], [0.8, 0.6, 0.2])
  assert.ok(d.face[0] < 0.2, `dark paper ${d.face[0]}`)
})

test('the light comes from the viewer, up and to the left, in every renderer', () => {
  const l = S.sketchLightView()
  assert.ok(Math.abs(Math.hypot(...l) - 1) < 1e-12)
  assert.ok(l[0] < 0 && l[1] > 0 && l[2] > 0, JSON.stringify(l))
})

test('the print is mechanical: fixed steps, fixed interval, instant under reduced motion', () => {
  assert.deepEqual(S.REVEAL_STEPS, [0.25, 0.5, 0.75, 1])
  assert.equal(S.revealStart(false), 0)
  assert.equal(S.revealStart(true), 1, 'reduced motion: the whole drawing at once')
  assert.equal(S.nextReveal(0), 0.25)
  assert.equal(S.nextReveal(0.5), 0.75)
  assert.equal(S.nextReveal(1), 1)
  assert.ok(S.REVEAL_STEP_MS > 0 && S.REVEAL_STEP_MS <= 100)
})

test('the GLSL library is generated from the same constants', () => {
  const g = S.SKETCH_STYLE_GLSL
  for (const fn of ['sketchHatch', 'sketchTone', 'sketchShadeInk', 'sketchCrease', 'sketchUnrevealed', 'sketchLightDir'])
    assert.match(g, new RegExp(`\\b${fn}\\(`), fn)
  assert.ok(g.includes('0.62') && g.includes('0.3') && g.includes('0.55'), 'tone thresholds and hatch strength')
})

test('neither renderer keeps a private copy of the look', () => {
  const concept = src('lib/concept-glsl.ts')
  assert.ok(concept.includes('SKETCH_STYLE_GLSL'), 'the concept shader embeds the shared library')
  assert.doesNotMatch(concept, /float hatch\(/, 'no private hatch in the concept shader')
  assert.doesNotMatch(concept, /lam > 0\.62/, 'no private tone rule in the concept shader')
  const viewport = src('lib/sketch-material.ts')
  assert.ok(viewport.includes('SKETCH_STYLE_GLSL'), 'the viewport material embeds the shared library')
  const renderer = src('lib/concept-renderer.ts')
  assert.doesNotMatch(renderer, /mix\(bg\.r, fg\.r/, 'colours come from sketch-style, not a copy')
  // The section cap's cut face too: its lining comes from the shared library
  // through sketch-material.ts, never a shader of its own.
  for (const p of ['components/viewport/SectionCap.tsx', 'components/viewport/SectionCaps.tsx']) {
    assert.doesNotMatch(src(p), /gl_FragCoord|fragmentShader|mod\(/, `${p} keeps no private hatch`)
  }
  assert.match(src('lib/sketch-material.ts'), /sketchSectionInk\(\)/, 'the cap lining is the shared rule')
})

// ─── Sketch mode gaps (Varun 2026-11-28: "fix the gaps") ────────────────────

/** sRGB byte -> linear, the standard EOTF. */
const lin = (c) => {
  const v = c / 255
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}
const linRgb = (rgb) => rgb.map(lin)
const sub = (a, b) => a.map((x, i) => x - b[i])
const ok = (rgb) => S.linearToOklab(linRgb(rgb))

test('OKLab: the round trip is the identity, and white is L = 1', () => {
  const w = S.linearToOklab([1, 1, 1])
  assert.ok(Math.abs(w[0] - 1) < 1e-4 && Math.abs(w[1]) < 1e-4 && Math.abs(w[2]) < 1e-4, JSON.stringify(w))
  for (const c of [[0.2, 0.5, 0.9], [0.03, 0.03, 0.04], [0.8, 0.6, 0.02]]) {
    const back = S.oklabToLinear(S.linearToOklab(c))
    for (let i = 0; i < 3; i++) assert.ok(Math.abs(back[i] - c[i]) < 1e-6, `${c} -> ${back}`)
  }
})

// Measured on the live app, 2026-11-28, on the heatsink's plate top
// (roshera-app/.scratch/gaps/before-{dark,light}.json). Neither mode tone-maps:
// the EffectComposer sets NoToneMapping and the programs in use carry no
// TONE_MAPPING. The difference is WHERE the emissive glow lands -- added in
// linear light to a lit grey in shaded mode, to near-black paper in Sketch.
const DARK = { shadedPlain: [173, 175, 189], shadedSelected: [227, 221, 190], paper: [42, 44, 48], sketchSelectedBefore: [164, 153, 55] }
const LIGHT = { shadedPlain: [196, 197, 209], shadedSelected: [238, 232, 209], paper: [231, 231, 230], sketchSelectedBefore: [255, 255, 230] }

test('the defect, measured: the additive glow on dark paper shifts L about 2.7x what shaded mode shows', () => {
  const shadedDL = ok(DARK.shadedSelected)[0] - ok(DARK.shadedPlain)[0]
  const sketchDL = ok(DARK.sketchSelectedBefore)[0] - ok(DARK.paper)[0]
  assert.ok(sketchDL > 2.5 * shadedDL, `shaded ΔL ${shadedDL.toFixed(3)}, sketch ΔL ${sketchDL.toFixed(3)}`)
})

test("the sketch glow is the shaded glow's own OKLab shift, applied to the sketch colour", () => {
  const want = sub(ok(DARK.shadedSelected), ok(DARK.shadedPlain))
  const out = S.sketchGlow(linRgb(DARK.paper), linRgb(DARK.shadedPlain), linRgb(DARK.shadedSelected))
  const got = sub(S.linearToOklab(out), ok(DARK.paper))
  for (let i = 0; i < 3; i++) assert.ok(Math.abs(got[i] - want[i]) < 2e-3, `Δ${'Lab'[i]} got ${got[i].toFixed(4)} want ${want[i].toFixed(4)}`)
  // No glow, no change: an unselected fragment keeps its sketch colour.
  const same = S.sketchGlow(linRgb(DARK.paper), linRgb(DARK.shadedPlain), linRgb(DARK.shadedPlain))
  for (let i = 0; i < 3; i++) assert.ok(Math.abs(same[i] - lin(DARK.paper[i])) < 1e-6)
})

test('light theme: the paper is near white, so the lightness shift clips at L = 1 but the amber shift stays', () => {
  const want = sub(ok(LIGHT.shadedSelected), ok(LIGHT.shadedPlain))
  const out = S.sketchGlow(linRgb(LIGHT.paper), linRgb(LIGHT.shadedPlain), linRgb(LIGHT.shadedSelected))
  for (const c of out) assert.ok(c >= 0 && c <= 1, `in gamut: ${out}`)
  assert.ok(S.linearToOklab(out)[0] <= 1 + 1e-6)
  const got = sub(S.linearToOklab(out), ok(LIGHT.paper))
  assert.ok(got[2] > 0.6 * want[2], `the yellow (b) shift survives: got ${got[2].toFixed(4)} want ${want[2].toFixed(4)}`)
  // Closer to the shaded shift than the additive glow was (it clipped to 255, 255, 230).
  const before = sub(ok(LIGHT.sketchSelectedBefore), ok(LIGHT.paper))
  const dist = (d) => Math.hypot(...sub(d, want))
  assert.ok(dist(got) < dist(before), `residual ${dist(got).toFixed(4)} vs before ${dist(before).toFixed(4)}`)
})

test('a cut face is drawn in section lining: full-ink 45° lines, unlike any shading tone', () => {
  // ISO 128-50 / ASME Y14.3: thin, evenly spaced lines at 45°. One direction
  // ("/"), full ink -- the shading hatch is half-strength, so a cut face never
  // reads as a lit surface.
  assert.equal(S.SKETCH_SECTION_SLOPE, -1)
  assert.equal(S.SKETCH_SECTION_INK, 1)
  assert.ok(S.SKETCH_SECTION_INK > S.SKETCH_HATCH_INK)
  let ink = 0
  for (let x = 0; x < 40; x++) for (let y = 0; y < 40; y++) ink += S.sketchSectionInk(x + 0.5, y + 0.5)
  assert.ok(ink > 0 && ink < 40 * 40, 'lines on paper, not a fill')
  // Along "/" (x and y both +1) the ink repeats.
  for (let k = 0; k < 6; k++) assert.equal(S.sketchSectionInk(3.5 + k, 3.5 + k), S.sketchSectionInk(3.5, 3.5))
  assert.match(S.SKETCH_STYLE_GLSL, /\bsketchSectionInk\(/)
  assert.match(S.SKETCH_STYLE_GLSL, /\bsketchGlow\(/)
  assert.doesNotMatch(S.SKETCH_STYLE_GLSL, /sRGBTransfer|toneMapping|#include/, 'self-contained: the cards embed it in a raw shader')
})

test("the viewport sketch sits on the viewport's own background, the cards on the page's", () => {
  assert.equal(S.SKETCH_VIEWPORT_PAPER_VAR, '--cad-viewport-bg')
  const controller = src('components/viewport/SketchStyleController.tsx')
  assert.match(controller, /sketchColors\(SKETCH_VIEWPORT_PAPER_VAR\)/, 'the viewport paper comes from the viewport background')
  const viewport = src('components/viewport/CADViewport.tsx')
  assert.ok(viewport.includes(`bg-[var(${S.SKETCH_VIEWPORT_PAPER_VAR})]`), 'and that is the variable the viewport is painted with')
  // The cards keep the page background (their pixels must not move).
  assert.match(src('components/panels/cards/ConceptCard.tsx'), /sketchColors\(\)/)
})
