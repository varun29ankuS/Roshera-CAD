import * as THREE from 'three'

/**
 * Bridge from CSS custom properties (oklch / rgb / hex / named) to
 * THREE.Color + alpha.
 *
 * Implementation note: we set the value as the `color` property on a
 * detached element and read back the computed style. Browsers normalise
 * `color` to `rgb(r, g, b)` or `rgba(r, g, b, a)` regardless of input
 * syntax — including modern color spaces like `oklch()` — so this works
 * across Chrome / Safari / Firefox without per-syntax parsing.
 */

export interface ResolvedColor {
  color: THREE.Color
  alpha: number
}

const FALLBACK: ResolvedColor = {
  color: new THREE.Color(0x888888),
  alpha: 1,
}

let probeEl: HTMLDivElement | null = null
let canvasCtx: CanvasRenderingContext2D | null = null

function getProbe(): HTMLDivElement | null {
  if (probeEl) return probeEl
  if (typeof document === 'undefined') return null
  const el = document.createElement('div')
  el.style.position = 'absolute'
  el.style.left = '-9999px'
  el.style.top = '-9999px'
  el.style.visibility = 'hidden'
  el.style.pointerEvents = 'none'
  // Never transition: the colour is read back the moment it is set. Under
  // reduced motion index.css gives every property a 0.01 ms transition, and a
  // colour mid-transition still reads as the one before -- the paper came
  // back as the ink and every pencil sketch printed as a solid blob
  // (2026-12-21). Inline !important outranks the stylesheet's.
  el.style.setProperty('transition-property', 'none', 'important')
  document.body.appendChild(el)
  probeEl = el
  return el
}

/**
 * Canvas 2D `fillStyle` round-trip — the browser always normalises the
 * setter input to a sRGB `rgb()` / `rgba()` / `#hex` getter return,
 * regardless of input space (oklch, lab, color(), etc.). Modern Chrome's
 * `getComputedStyle().color` may keep wide-gamut inputs in their original
 * function form (e.g. `oklch(0.65 0.22 25)` for high-chroma reds), which
 * breaks a pure-regex `rgba?\(...\)` parse. Round-tripping through a
 * canvas guarantees we get a parseable string.
 */
function getCanvasCtx(): CanvasRenderingContext2D | null {
  if (canvasCtx) return canvasCtx
  if (typeof document === 'undefined') return null
  const cv = document.createElement('canvas')
  cv.width = 1
  cv.height = 1
  // Read back on every themed colour lookup (see `rasteriseToSrgb`).
  const ctx = cv.getContext('2d', { willReadFrequently: true })
  if (!ctx) return null
  canvasCtx = ctx
  return ctx
}

function normaliseToSrgb(value: string): string {
  const ctx = getCanvasCtx()
  if (!ctx) return value
  // Reset to a known value first; if the assignment below is rejected
  // (invalid input), `fillStyle` retains the previous value.
  ctx.fillStyle = '#000'
  ctx.fillStyle = value
  return String(ctx.fillStyle)
}

/**
 * Rasterise one pixel in `value` and read the sRGB bytes back — the one
 * conversion every browser must perform, whatever syntax it chooses to KEEP
 * a colour in. Current Chrome returns `oklch(...)` from both
 * `getComputedStyle().color` AND the canvas `fillStyle` getter, so the
 * string paths above both failed to parse and every themed viewport colour
 * (selection yellow, edges, grid) silently fell back to grey `#888888` —
 * found 2026-11-05: a selected part was painted grey-on-grey. `null` when
 * the browser rejects `value` outright.
 */
function rasteriseToSrgb(value: string): ResolvedColor | null {
  const ctx = getCanvasCtx()
  if (!ctx) return null
  // A rejected assignment leaves the previous fillStyle; use a sentinel the
  // input can never legitimately produce so a rejection is detectable.
  ctx.fillStyle = 'rgba(1, 2, 3, 0.5)'
  const sentinel = String(ctx.fillStyle)
  ctx.fillStyle = value
  if (String(ctx.fillStyle) === sentinel && value.replace(/\s/g, '') !== 'rgba(1,2,3,0.5)') {
    return null
  }
  ctx.clearRect(0, 0, 1, 1)
  ctx.fillRect(0, 0, 1, 1)
  const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data
  if (a === 0) {
    return { color: new THREE.Color(0, 0, 0), alpha: 0 }
  }
  // getImageData returns un-premultiplied bytes for a single opaque-or-not
  // pixel drawn over a cleared (transparent) canvas.
  return { color: new THREE.Color(r / 255, g / 255, b / 255), alpha: a / 255 }
}

/**
 * Resolves a CSS variable on `:root` (e.g. `--cad-grid`) to a THREE.Color
 * plus its alpha component. Falls back to neutral grey on any failure.
 */
export function resolveCssVar(varName: string): ResolvedColor {
  const probe = getProbe()
  if (!probe) return FALLBACK
  probe.style.color = ''
  probe.style.color = `var(${varName})`
  // If the var didn't resolve, color stays as the inherited default
  // (typically a foreground value); we test for an unset var explicitly.
  const raw = getComputedStyle(document.documentElement)
    .getPropertyValue(varName)
    .trim()
  if (!raw) return FALLBACK

  const computed = getComputedStyle(probe).color
  return toResolved(computed)
}

/** String parse first (cheap); pixel readback when the browser kept the
 *  colour in a form the parser cannot read (oklch, lab, color(), ...). */
function toResolved(computed: string): ResolvedColor {
  const parsed = parseRgbString(normaliseToSrgb(computed))
  if (parsed !== FALLBACK) return parsed
  return rasteriseToSrgb(computed) ?? FALLBACK
}

/**
 * Parses any CSS color string by routing it through the browser's
 * computed-style normaliser. Always returns rgb()/rgba() regardless of
 * input format (oklch, hsl, hex, named).
 */
export function parseCssColor(value: string): ResolvedColor {
  const probe = getProbe()
  if (!probe) return FALLBACK
  probe.style.color = ''
  probe.style.color = value
  const computed = getComputedStyle(probe).color
  if (!computed) return FALLBACK
  return toResolved(computed)
}

function parseRgbString(value: string): ResolvedColor {
  // Hex form (`#rrggbb` or `#rrggbbaa`) — canvas serialises opaque
  // colours this way.
  if (value.startsWith('#')) {
    const hex = value.slice(1)
    if (hex.length === 6 || hex.length === 8) {
      const r = parseInt(hex.slice(0, 2), 16)
      const g = parseInt(hex.slice(2, 4), 16)
      const b = parseInt(hex.slice(4, 6), 16)
      const a = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) / 255 : 1
      if (![r, g, b].some(Number.isNaN)) {
        return {
          color: new THREE.Color(r / 255, g / 255, b / 255),
          alpha: a,
        }
      }
    }
  }
  const match = value.match(/rgba?\(([^)]+)\)/i)
  if (!match) return FALLBACK
  const parts = match[1].split(/[,\s/]+/).filter(Boolean).map((s) => parseFloat(s))
  if (parts.length < 3 || parts.some((p) => Number.isNaN(p))) return FALLBACK
  const [r, g, b, a] = parts
  return {
    color: new THREE.Color(r / 255, g / 255, b / 255),
    alpha: a === undefined ? 1 : a,
  }
}
