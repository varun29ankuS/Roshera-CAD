/**
 * STATE MARKS (Blackboard round B3, 2026-12-21)
 * =============================================
 * Every row of work carries one of eleven marks, drawn as a corner badge on
 * its operation icon (or leading the row when it has no icon -- a question).
 * They follow drawing-sheet conventions (Varun 12-21): dashed = not made yet
 * (a phantom line), solid = made, a stamp = inspected. One meaning per colour:
 * green proven, blue you, amber refused, red failed; everything else grey or
 * the text colour.
 *
 *   todo      To be taken up   dashed hollow circle        grey
 *   ongoing   Ongoing          circle filling in 4 steps   ink
 *   done      Done             solid dot                   ink   (ran, not checked)
 *   cert      Certified        inspection stamp            green (the ONLY green)
 *   wait      Waiting on you   pen nib                     blue
 *   unsure    Have a look      eye                         blue  (Varun's 11th mark)
 *   refused   Refused          no-entry sign               amber
 *   failed    Failed           cross                       red   (the only red)
 *   skip      Skipped          dash                        grey
 *   undone    Undone           back-arrow, row struck      grey
 *   replaced  Replaced         arrow down to the new row   grey
 *
 * A mark is DERIVED, never stored: a step row keeps its six statuses (the
 * MCP writes them), and the board reads the mark from the status plus what
 * the turn says around it. `cert` comes only from a soundness card that says
 * sound; `todo`, `skip` and `replaced` only from a plan line.
 *
 * The artwork is plain SVG strings on a 16 x 16 grid (like model-glyphs.ts),
 * so the tests read it. `heavy` is the cut for the 13 px badge and the 9 px
 * header pip: fewer, thicker strokes. Cut-outs are filled with `--halo`, the
 * colour of whatever the mark sits on, so they read as holes on any row.
 *
 * Pure, relative imports only: node's strip-types runner tests it.
 */

import type { StepStatus } from './blackboard-cards.ts'

export const STEP_MARKS = [
  'todo',
  'ongoing',
  'done',
  'cert',
  'wait',
  'unsure',
  'refused',
  'failed',
  'skip',
  'undone',
  'replaced',
] as const

export type StepMark = (typeof STEP_MARKS)[number]

/** Today's six step statuses and the mark each one shows (states.html table,
 *  with Varun's decision 1: "unsure" is the blue eye, "have a look at this").
 *  `unchecked` is a done dot: "ran, not checked" is what the dot means, and the
 *  dashed square it had in B1 now means "not made yet". */
export const STATUS_MARK: Readonly<Record<StepStatus, StepMark>> = {
  running: 'ongoing',
  done: 'done',
  unchecked: 'done',
  refused: 'refused',
  failed: 'failed',
  unsure: 'unsure',
}

export function markOfStatus(status: StepStatus): StepMark {
  return STATUS_MARK[status]
}

/** A soundness card's mark: the green stamp ONLY when it says sound. An
 *  unsound one is a failure; a partial one (not every check ran) asks for a
 *  look -- never a stamp. */
export function markOfSoundness(sound: boolean | null | undefined): StepMark {
  if (sound === true) return 'cert'
  if (sound === false) return 'failed'
  return 'unsure'
}

/** What each mark says, for a screen reader and a hover. */
export const MARK_WORD: Readonly<Record<StepMark, string>> = {
  todo: 'to be taken up',
  ongoing: 'running now',
  done: 'done',
  cert: 'checked and proven',
  wait: 'waiting on you',
  unsure: 'have a look at this',
  refused: 'refused',
  failed: 'failed',
  skip: 'skipped',
  undone: 'undone',
  replaced: 'replaced by a later row',
}

/** The colour each mark takes: one meaning per colour. */
export const MARK_TONE: Readonly<Record<StepMark, string>> = {
  todo: 'text-muted-foreground',
  ongoing: 'text-foreground',
  done: 'text-foreground',
  cert: 'text-emerald-600 dark:text-emerald-400',
  wait: 'text-sky-700 dark:text-sky-300',
  unsure: 'text-sky-700 dark:text-sky-300',
  refused: 'text-mark-refused',
  failed: 'text-red-600 dark:text-red-400',
  skip: 'text-muted-foreground',
  undone: 'text-muted-foreground',
  replaced: 'text-muted-foreground',
}

/** Marks that count as finished in the header's "3 of 6". */
export function isDoneMark(m: StepMark): boolean {
  return m === 'done' || m === 'cert'
}

// ── The artwork ──────────────────────────────────────────────────────────

const HALO = 'style="fill:var(--halo,var(--card))"'
const HALO_S = 'style="stroke:var(--halo,var(--card))"'

/** The ongoing mark's four fixed frames: empty, a quarter, a half, three
 *  quarters (never full, never a smooth spinner). */
export const ONGOING_FRAMES = 4
/** The frame shown when nothing moves: reduced motion, a stored row. */
export const ONGOING_STILL_FRAME = 2

/** A filled sector from 12 o'clock, clockwise, `frac` of a turn. */
function wedge(frac: number, r: number): string {
  const a = 2 * Math.PI * frac
  const x = 8 + r * Math.sin(a)
  const y = 8 - r * Math.cos(a)
  const large = frac > 0.5 ? 1 : 0
  return `<path d="M8 8 L8 ${(8 - r).toFixed(2)} A${r} ${r} 0 ${large} 1 ${x.toFixed(2)} ${y.toFixed(2)} Z" fill="currentColor"/>`
}

/**
 * The inner markup of one mark on the 16 x 16 grid. `frame` is for
 * `ongoing` only (0..3); the still frame is the half.
 */
export function markSvg(mark: StepMark, heavy = false, frame: number = ONGOING_STILL_FRAME): string {
  switch (mark) {
    case 'todo':
      return heavy
        ? '<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="2.2" stroke-dasharray="3.52 2.35" transform="rotate(-75 8 8)"/>'
        : '<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-dasharray="2.64 1.76" transform="rotate(-80 8 8)"/>'
    case 'ongoing': {
      const r = 6
      const ring = `<circle cx="8" cy="8" r="${heavy ? 5.9 : 6}" fill="none" stroke="currentColor" stroke-width="${heavy ? 1.9 : 1.4}"/>`
      const f = Math.max(0, Math.min(ONGOING_FRAMES - 1, Math.round(frame)))
      return f === 0 ? ring : ring + wedge(f / ONGOING_FRAMES, r)
    }
    case 'done':
      return `<circle cx="8" cy="8" r="${heavy ? 5.2 : 4.4}" fill="currentColor"/>`
    case 'cert':
      // The inspection stamp. At badge size a ring + tick is mush, so the
      // heavy cut is a filled stamp with the tick cut out.
      return heavy
        ? `<circle cx="8" cy="8" r="7" fill="currentColor"/><path d="M4.6 8.3 L7 10.7 L11.5 5.6" fill="none" ${HALO_S} stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"/>`
        : '<circle cx="8" cy="8" r="6.3" fill="none" stroke="currentColor" stroke-width="1.4"/>' +
            '<circle cx="8" cy="8" r="4.6" fill="none" stroke="currentColor" stroke-width="0.6" opacity="0.55"/>' +
            '<path d="M5.4 8.2 L7.3 10.1 L10.8 6.1" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>'
    case 'wait':
      // A fountain-pen nib, point down-left (writing), slit and breather hole cut out.
      return heavy
        ? '<g transform="rotate(40 8 8)">' +
            '<path d="M8 15.6 L3.9 8.6 C3.6 8 3.7 7.3 4.1 6.8 L5.6 3.4 H10.4 L11.9 6.8 C12.3 7.3 12.4 8 12.1 8.6 Z" fill="currentColor"/>' +
            '<rect x="5.4" y="0.6" width="5.2" height="2.2" rx="0.5" fill="currentColor"/>' +
            `<path d="M8 14.6 V9.6" ${HALO_S} stroke-width="1.3" stroke-linecap="round"/>` +
            `<circle cx="8" cy="8.6" r="1.25" ${HALO}/></g>`
        : '<g transform="rotate(40 8 8)">' +
            '<path d="M8 15.3 L4.3 8.9 C4 8.3 4.1 7.6 4.5 7.1 L6 3.8 H10 L11.5 7.1 C11.9 7.6 12 8.3 11.7 8.9 Z" fill="currentColor"/>' +
            '<rect x="5.8" y="1.2" width="4.4" height="1.9" rx="0.45" fill="currentColor"/>' +
            `<path d="M8 14.3 V9.7" ${HALO_S} stroke-width="1" stroke-linecap="round"/>` +
            `<circle cx="8" cy="8.8" r="1" ${HALO}/></g>`
    case 'unsure':
      // An open eye: "have a look at this". Heavy: a filled almond with the
      // iris cut out and the pupil left in.
      return heavy
        ? '<path d="M0.6 8 C3.2 3.4 12.8 3.4 15.4 8 C12.8 12.6 3.2 12.6 0.6 8 Z" fill="currentColor"/>' +
            `<circle cx="8" cy="8" r="2.9" ${HALO}/><circle cx="8" cy="8" r="1.5" fill="currentColor"/>`
        : '<path d="M1.3 8 C3.7 4.1 12.3 4.1 14.7 8 C12.3 11.9 3.7 11.9 1.3 8 Z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/>' +
            '<circle cx="8" cy="8" r="2.3" fill="currentColor"/>'
    case 'refused':
      return heavy
        ? `<circle cx="8" cy="8" r="7" fill="currentColor"/><rect x="3.6" y="6.75" width="8.8" height="2.5" rx="0.6" ${HALO}/>`
        : `<circle cx="8" cy="8" r="6.4" fill="currentColor"/><rect x="4.1" y="7.05" width="7.8" height="1.9" rx="0.6" ${HALO}/>`
    case 'failed':
      return `<path d="M4.4 4.4 L11.6 11.6 M11.6 4.4 L4.4 11.6" fill="none" stroke="currentColor" stroke-width="${heavy ? 2.9 : 2.2}" stroke-linecap="round"/>`
    case 'skip':
      return `<path d="M3.8 8 H12.2" stroke="currentColor" stroke-width="${heavy ? 2.9 : 2.2}" stroke-linecap="round"/>`
    case 'undone': {
      const w = heavy ? 2.2 : 1.6
      return (
        `<path d="M4.6 6.2 H9.4 A3.2 3.2 0 0 1 9.4 12.6 H6" fill="none" stroke="currentColor" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>` +
        `<path d="M7.2 3.6 L4.6 6.2 L7.2 8.8" fill="none" stroke="currentColor" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>`
      )
    }
    case 'replaced': {
      const w = heavy ? 2.2 : 1.6
      return (
        `<path d="M4.6 2.8 V7.6 A2.6 2.6 0 0 0 7.2 10.2 H12" fill="none" stroke="currentColor" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>` +
        `<path d="M9.4 7.6 L12 10.2 L9.4 12.8" fill="none" stroke="currentColor" stroke-width="${w}" stroke-linecap="round" stroke-linejoin="round"/>`
      )
    }
  }
}

/**
 * The whole inner markup a mark draws. `animate` (ongoing only) draws all four
 * frames, each shown for a quarter of the cycle by CSS (`.mk-anim`, index.css),
 * plus the still half frame that reduced motion shows instead; a still mark
 * draws only the half frame.
 */
export function markMarkup(mark: StepMark, opts: { heavy?: boolean; animate?: boolean } = {}): string {
  const heavy = opts.heavy ?? false
  if (mark === 'ongoing' && opts.animate) {
    let out = ''
    for (let i = 0; i < ONGOING_FRAMES; i++) out += `<g class="mk-fr mk-fr${i}">${markSvg(mark, heavy, i)}</g>`
    return out + `<g class="mk-still">${markSvg(mark, heavy, ONGOING_STILL_FRAME)}</g>`
  }
  return markSvg(mark, heavy)
}
