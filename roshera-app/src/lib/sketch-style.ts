/**
 * THE SKETCH LOOK -- one source for every renderer that draws in it.
 * ==================================================================
 * The pencil style of the concept cards (Varun 2026-11-27: "the most
 * aesthetic sketches you have ever done for me"), shared by:
 *   - the concept cards' ray-marched SDF shader (concept-glsl.ts), and
 *   - the viewport's Sketch display mode on the kernel's real mesh
 *     (sketch-material.ts).
 * Both embed SKETCH_STYLE_GLSL and read their colours from `sketchColors`,
 * so the look cannot drift (test/sketch-style.test.mjs fails if either keeps
 * a private copy).
 *
 * The look:
 *   - PAPER: every lit surface is the paper tone -- a whisper (7%) of the
 *     ink on the page background. The part's own colour is not used.
 *   - THREE TONES from one light (from the viewer, up and to the left):
 *     light = paper; middle = paper + one diagonal hatch; dark = crossed
 *     hatch. Hatching is screen-space, one pixel in every five.
 *   - INK on creases and silhouettes (each renderer finds those its own
 *     way: the SDF from its field, the mesh from its normals and edges).
 *   - LIGHT AND DARK: ink is the theme's foreground, paper its background,
 *     caution its caution colour -- read from CSS on every draw.
 *   - THE PRINT: a new drawing appears top to bottom in four fixed steps,
 *     70 ms apart (mechanical, never eased); instantly under reduced motion.
 *
 * The TypeScript functions below mirror the GLSL ones line for line; the
 * GLSL is generated from the same constants.
 */

import { resolveCssVar } from './css-color.ts'

// ── constants (the GLSL is generated from these) ──────────────────────

/** lam above this: the light tone (paper, no hatch). */
export const SKETCH_TONE_LIGHT = 0.62
/** lam above this (and not light): the middle tone (one hatch). */
export const SKETCH_TONE_MID = 0.3
/** Ink strength of a hatch line. */
export const SKETCH_HATCH_INK = 0.55
/** One hatch pixel in every this many. */
export const SKETCH_HATCH_SPACING = 5
/** Crease ink fades in between these normal differences. */
export const SKETCH_CREASE_FROM = 0.03
export const SKETCH_CREASE_TO = 0.08
/** Paper = background mixed this far toward the ink. */
export const SKETCH_PAPER_INK = 0.07
/** The light, in the viewer's frame: -forward + UP * up - RIGHT * right. */
export const SKETCH_LIGHT_UP = 0.7
export const SKETCH_LIGHT_LEFT = 0.45

/**
 * A CUT FACE (a section cap) in section lining -- ISO 128-50 / ASME Y14.3:
 * evenly spaced 45° lines ("/", slope -1 in gl_FragCoord), full ink. The
 * shading hatch is half-strength ink, so a cut face never reads as a lit one.
 */
export const SKETCH_SECTION_SLOPE = -1
export const SKETCH_SECTION_INK = 1
export const SKETCH_SECTION_SPACING = SKETCH_HATCH_SPACING
/** The CSS variable the viewport is painted with: the viewport sketch's paper. */
export const SKETCH_VIEWPORT_PAPER_VAR = '--cad-viewport-bg'

/** The stepped print. */
export const REVEAL_STEPS: readonly number[] = [0.25, 0.5, 0.75, 1]
export const REVEAL_STEP_MS = 70

// ── TypeScript mirrors of the GLSL ────────────────────────────────────

/** 0 light, 1 middle, 2 dark -- GLSL `sketchTone`. */
export function sketchTone(lam: number): 0 | 1 | 2 {
  return lam > SKETCH_TONE_LIGHT ? 0 : lam > SKETCH_TONE_MID ? 1 : 2
}

/** GLSL `sketchHatch` at pixel (x, y): step(mod(x*slope + y, spacing), 1). */
export function sketchHatch(x: number, y: number, spacing: number, slope: number): 0 | 1 {
  const c = x * slope + y
  const m = c - spacing * Math.floor(c / spacing)
  return m <= 1 ? 1 : 0
}

/** GLSL `sketchShadeInk`: the hatch ink for a surface lit at `lam`. */
export function sketchShadeInk(lam: number, x: number, y: number): number {
  const tone = sketchTone(lam)
  let ink = 0
  if (tone >= 1) ink = Math.max(ink, SKETCH_HATCH_INK * sketchHatch(x, y, SKETCH_HATCH_SPACING, 1))
  if (tone >= 2) ink = Math.max(ink, SKETCH_HATCH_INK * sketchHatch(x, y, SKETCH_HATCH_SPACING, -1))
  return ink
}

/** GLSL `sketchLightDir(right, up, fwd)` in the viewer's frame (x right, y up, looking down -z). */
export function sketchLightView(): [number, number, number] {
  const v: [number, number, number] = [-SKETCH_LIGHT_LEFT, SKETCH_LIGHT_UP, 1]
  const l = Math.hypot(...v)
  return [v[0] / l, v[1] / l, v[2] / l]
}

/** GLSL `sketchSectionInk`: the section-lining ink of a cut face at pixel (x, y). */
export function sketchSectionInk(x: number, y: number): number {
  return SKETCH_SECTION_INK * sketchHatch(x, y, SKETCH_SECTION_SPACING, SKETCH_SECTION_SLOPE)
}

// OKLab (Björn Ottosson, 2020) from LINEAR sRGB, and back. The GLSL below
// carries the same coefficients.
const OK_M1 = [
  [0.4122214708, 0.5363325363, 0.0514459929],
  [0.2119034982, 0.6806995451, 0.1073969566],
  [0.0883024619, 0.2817188376, 0.6299787005],
] as const
const OK_M2 = [
  [0.2104542553, 0.793617785, -0.0040720468],
  [1.9779984951, -2.428592205, 0.4505937099],
  [0.0259040371, 0.7827717662, -0.808675766],
] as const
const OK_M2_INV = [
  [1, 0.3963377774, 0.2158037573],
  [1, -0.1055613458, -0.0638541728],
  [1, -0.0894841775, -1.291485548],
] as const
const OK_M1_INV = [
  [4.0767416621, -3.3077115913, 0.2309699292],
  [-1.2684380046, 2.6097574011, -0.3413193965],
  [-0.0041960863, -0.7034186147, 1.707614701],
] as const

const mul = (m: readonly (readonly number[])[], v: readonly number[]): Rgb => [
  m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
  m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
  m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
]

/** Linear sRGB -> OKLab [L, a, b]. */
export function linearToOklab(rgb: readonly number[]): Rgb {
  const lms = mul(OK_M1, rgb).map((x) => Math.cbrt(Math.max(x, 0)))
  return mul(OK_M2, lms)
}

/** OKLab -> linear sRGB (unclamped). */
export function oklabToLinear(lab: readonly number[]): Rgb {
  const lms = mul(OK_M2_INV, lab).map((x) => x * x * x)
  return mul(OK_M1_INV, lms)
}

/**
 * GLSL `sketchGlow`: the selection glow on a sketched surface, all in linear
 * sRGB. `plain` and `lit` are what the SHADED modes would draw at this very
 * fragment without and with the glow; the sketch colour gets the same shift
 * in OKLab (perceived lightness and hue), so a selection reads as bright in
 * Sketch as it does shaded. L is held in [0, 1] before converting back (so a
 * near-white paper keeps the hue shift instead of clipping to white), and the
 * result is clamped into the gamut.
 */
export function sketchGlow(sketch: readonly number[], plain: readonly number[], lit: readonly number[]): Rgb {
  const s = linearToOklab(sketch)
  const p = linearToOklab(plain)
  const l = linearToOklab(lit)
  const lab: Rgb = [Math.min(Math.max(s[0] + l[0] - p[0], 0), 1), s[1] + l[1] - p[1], s[2] + l[2] - p[2]]
  return oklabToLinear(lab).map((x) => Math.min(Math.max(x, 0), 1)) as Rgb
}

export function revealStart(reducedMotion: boolean): number {
  return reducedMotion ? 1 : 0
}

export function nextReveal(current: number): number {
  return REVEAL_STEPS.find((r) => r > current) ?? 1
}

// ── colours ───────────────────────────────────────────────────────────

export type Rgb = [number, number, number]

export interface SketchColors {
  /** sRGB 0..1. */
  ink: Rgb
  face: Rgb
  warn: Rgb
}

export function sketchPalette(fg: Rgb, bg: Rgb, warn: Rgb): SketchColors {
  const mix = (a: number, b: number) => a + (b - a) * SKETCH_PAPER_INK
  return { ink: fg, face: [mix(bg[0], fg[0]), mix(bg[1], fg[1]), mix(bg[2], fg[2])], warn }
}

/**
 * The theme's palette, read from CSS now (call per draw: themes change).
 * `paperVar` is the background the drawing sits on: the page's for a card,
 * `SKETCH_VIEWPORT_PAPER_VAR` for the viewport.
 */
export function sketchColors(paperVar: string = '--background'): SketchColors {
  const rgb = (v: string): Rgb => {
    const c = resolveCssVar(v).color
    return [c.r, c.g, c.b]
  }
  return sketchPalette(rgb('--foreground'), rgb(paperVar), rgb('--caution'))
}

/** True when the OS asks for less motion. */
export function prefersReducedMotion(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-reduced-motion: reduce)').matches
  )
}

// ── GLSL ──────────────────────────────────────────────────────────────

/** A GLSL ES float literal: always with a decimal point, never NaN. */
export function glslFloat(n: number): string {
  if (!Number.isFinite(n)) throw new Error(`not a finite number: ${n}`)
  if (Number.isInteger(n)) return `${n === 0 ? 0 : n}.0`
  let s = String(n)
  if (s.includes('e')) s = n.toFixed(12).replace(/0+$/, '')
  return s.includes('.') ? s : `${s}.0`
}

const f = glslFloat

/** A GLSL function `vec3 name(vec3 v)` multiplying `v` by the row-major matrix `m`. */
function glslRows(name: string, m: readonly (readonly number[])[]): string {
  const row = (r: readonly number[]) => `dot(vec3(${r.map(f).join(', ')}), v)`
  return `vec3 ${name}(vec3 v) { return vec3(${m.map(row).join(', ')}); }`
}

/** The shared GLSL. Needs nothing but gl_FragCoord; every input is an argument. */
export const SKETCH_STYLE_GLSL = `
// ── SKETCH_STYLE (lib/sketch-style.ts) ──
float sketchHatch(float spacing, float slope) {
  float c = gl_FragCoord.x * slope + gl_FragCoord.y;
  return step(mod(c, spacing), 1.0);
}
float sketchTone(float lam) {
  return lam > ${f(SKETCH_TONE_LIGHT)} ? 0.0 : lam > ${f(SKETCH_TONE_MID)} ? 1.0 : 2.0;
}
float sketchShadeInk(float lam) {
  float tone = sketchTone(lam);
  float ink = 0.0;
  if (tone >= 1.0) ink = max(ink, ${f(SKETCH_HATCH_INK)} * sketchHatch(${f(SKETCH_HATCH_SPACING)}, 1.0));
  if (tone >= 2.0) ink = max(ink, ${f(SKETCH_HATCH_INK)} * sketchHatch(${f(SKETCH_HATCH_SPACING)}, -1.0));
  return ink;
}
float sketchCrease(float c) {
  return smoothstep(${f(SKETCH_CREASE_FROM)}, ${f(SKETCH_CREASE_TO)}, c);
}
vec3 sketchLightDir(vec3 right, vec3 up, vec3 fwd) {
  return normalize(-fwd + ${f(SKETCH_LIGHT_UP)} * up - ${f(SKETCH_LIGHT_LEFT)} * right);
}
bool sketchUnrevealed(float reveal, float height) {
  return 1.0 - gl_FragCoord.y / height > reveal;
}
float sketchSectionInk() {
  return ${f(SKETCH_SECTION_INK)} * sketchHatch(${f(SKETCH_SECTION_SPACING)}, ${f(SKETCH_SECTION_SLOPE)});
}
${glslRows('sketchOkM1', OK_M1)}
${glslRows('sketchOkM2', OK_M2)}
${glslRows('sketchOkM2Inv', OK_M2_INV)}
${glslRows('sketchOkM1Inv', OK_M1_INV)}
vec3 sketchToOklab(vec3 rgb) {
  vec3 lms = pow(max(sketchOkM1(rgb), vec3(0.0)), vec3(1.0 / 3.0));
  return sketchOkM2(lms);
}
vec3 sketchFromOklab(vec3 lab) {
  vec3 lms = sketchOkM2Inv(lab);
  return sketchOkM1Inv(lms * lms * lms);
}
vec3 sketchGlow(vec3 sketchLin, vec3 plainLin, vec3 litLin) {
  vec3 lab = sketchToOklab(sketchLin) + sketchToOklab(litLin) - sketchToOklab(plainLin);
  lab.x = clamp(lab.x, 0.0, 1.0);
  return clamp(sketchFromOklab(lab), 0.0, 1.0);
}
`
