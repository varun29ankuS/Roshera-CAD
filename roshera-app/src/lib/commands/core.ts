/**
 * The command registry's pure core (U1, vault
 * specs/2026-12-12-command-registry-u1.md).
 *
 * Every action in the app -- a ribbon button, a palette row, a key, a menu
 * item, an agent's call -- is ONE entry: its id, its one label, where it
 * applies, its shortcuts, and the plain-words reason it is unavailable. The
 * surfaces are generated from the entries, so an action exists once and
 * every surface agrees about it (mapped 2026-12-12: undo had two
 * implementations, part delete three, export three wrappers; the toolbar
 * advertised "M" for Measure that nothing bound).
 *
 * This file holds what needs no app state: shortcut chords, which command a
 * key means where you are, the clash check, availability, and the palette's
 * ranking. Dependency free (`test/command-core.test.mjs`).
 */

/** Where you are: a workspace, the sketch bench ('sketch': its tools are
 *  registry commands), or the older sketch panel ('sketch-panel', reached
 *  from the model tree's Edit sketch on a server sketch; it keeps its own
 *  keys, so only the everywhere commands apply while it is open). */
export type Context = 'part' | 'assembly' | 'drawing' | 'dfm' | 'simulate' | 'sketch' | 'sketch-panel'

const CONTEXT_LABEL: Record<Context, string> = {
  part: 'Part',
  assembly: 'Assembly',
  drawing: 'Drawing',
  dfm: 'DFM',
  simulate: 'Simulate',
  sketch: 'Sketch',
  'sketch-panel': 'Sketch',
}

/** The minimum a command's availability rule reads. */
export interface CommandState {
  context: Context
}

/** One command, as the registry holds it. `S` is the app's state snapshot. */
export interface CommandDef<S extends CommandState = CommandState> {
  id: string
  /** The one label every surface shows. */
  label: string
  /** The heading it is listed under (palette, menus). */
  group: string
  /** Where it applies. */
  where: readonly Context[]
  /** Its keys, in the places it applies ('Ctrl+Z', 'Shift+1', 'K', 'Del'). */
  shortcuts?: readonly string[]
  /** Extra words the palette matches. */
  keywords?: readonly string[]
  /** Why it cannot run now, in plain words -- or null when it can. Pure and
   *  synchronous: the surfaces, the agent and the tests all ask it. */
  available?: (state: S) => string | null
  /** Ctrl+K opens the palette even while a field has the focus; nothing
   *  else does. */
  whileTyping?: boolean
  /** Its key does nothing, and says nothing, when it cannot run (Enter
   *  applies an open tool; with no tool open, Enter is left alone). */
  quiet?: boolean
}

// ── Shortcuts ───────────────────────────────────────────────────────────

/** A key press, as a shortcut names it. */
export interface Chord {
  ctrl: boolean
  shift: boolean
  alt: boolean
  /** 'z', '1', 'Numpad1', 'Delete', 'Escape', 'F2' ... */
  key: string
}

/** The slice of a KeyboardEvent a chord is matched against. */
export interface KeyLike {
  key: string
  code: string
  ctrlKey: boolean
  metaKey: boolean
  shiftKey: boolean
  altKey: boolean
}

/** Names a shortcut may use for a key, and the `KeyboardEvent.key` each is. */
const NAMED: Record<string, string> = {
  Del: 'Delete',
  Backspace: 'Backspace',
  Esc: 'Escape',
  Enter: 'Enter',
  Space: ' ',
  Tab: 'Tab',
  Home: 'Home',
  End: 'End',
  Up: 'ArrowUp',
  Down: 'ArrowDown',
  Left: 'ArrowLeft',
  Right: 'ArrowRight',
}
const NAME_OF: Record<string, string> = Object.fromEntries(Object.entries(NAMED).map(([n, k]) => [k, n]))

/** A shortcut's text ('Ctrl+Shift+Z') as a chord. Throws on text that is
 *  not one: a registry entry with a broken shortcut is a bug to see at once. */
export function parseShortcut(text: string): Chord {
  const parts = text.split('+')
  const last = parts.pop() ?? ''
  const chord: Chord = { ctrl: false, shift: false, alt: false, key: '' }
  for (const m of parts) {
    if (m === 'Ctrl') chord.ctrl = true
    else if (m === 'Shift') chord.shift = true
    else if (m === 'Alt') chord.alt = true
    else throw new Error(`not a shortcut: "${text}" (modifier "${m}")`)
  }
  if (/^[A-Za-z]$/.test(last) || /^[0-9]$/.test(last)) chord.key = last.toLowerCase()
  else if (/^Numpad[0-9]$/.test(last) || /^F([1-9]|1[0-2])$/.test(last)) chord.key = last
  else if (NAMED[last] !== undefined) chord.key = NAMED[last]
  else throw new Error(`not a shortcut: "${text}"`)
  return chord
}

/** A chord as a menu prints it. */
export function formatShortcut(c: Chord): string {
  const mods = [c.ctrl && 'Ctrl', c.shift && 'Shift', c.alt && 'Alt'].filter(Boolean)
  const key = NAME_OF[c.key] ?? (c.key.length === 1 ? c.key.toUpperCase() : c.key)
  return [...mods, key].join('+')
}

/** Does this key press ask for this chord? Cmd counts as Ctrl. A digit and a
 *  numpad key are read from the physical key (`code`): with Shift held a
 *  digit's `key` is a punctuation mark that depends on the keyboard layout,
 *  and a numpad key's `key` is the same digit as the top row's. */
export function matchesShortcut(c: Chord, e: KeyLike): boolean {
  if (c.ctrl !== (e.ctrlKey || e.metaKey) || c.shift !== e.shiftKey || c.alt !== e.altKey) return false
  if (/^[0-9]$/.test(c.key)) return e.code === `Digit${c.key}`
  if (c.key.startsWith('Numpad')) return e.code === c.key
  if (c.key.length === 1) return e.key.toLowerCase() === c.key
  return e.key === c.key
}

/** The command a key press means where you are, if any. */
export function commandForKey<D extends CommandDef<never>>(defs: readonly D[], context: Context, e: KeyLike): D | null {
  for (const d of defs) {
    if (!d.where.includes(context) || !d.shortcuts) continue
    if (d.shortcuts.some((s) => matchesShortcut(parseShortcut(s), e))) return d
  }
  return null
}

/** Every key two commands claim in the same place ('R in part: a, b'). */
export function shortcutClashes(defs: readonly CommandDef<never>[]): string[] {
  const claims = new Map<string, string[]>()
  for (const d of defs) {
    for (const s of d.shortcuts ?? []) {
      const chord = formatShortcut(parseShortcut(s))
      for (const where of d.where) {
        const k = `${chord} in ${where}`
        claims.set(k, [...(claims.get(k) ?? []), d.id])
      }
    }
  }
  return [...claims].filter(([, ids]) => ids.length > 1).map(([k, ids]) => `${k}: ${ids.join(', ')}`)
}

// ── Availability ────────────────────────────────────────────────────────

/** Why `def` cannot run in `state`, in plain words, or null when it can.
 *  Outside the places it applies it says where it does. */
export function availability<S extends CommandState>(def: CommandDef<S>, state: S): string | null {
  if (!def.where.includes(state.context)) {
    const here = state.context === 'sketch' || state.context === 'sketch-panel' ? 'Not while sketching' : `Not in the ${CONTEXT_LABEL[state.context]} workspace`
    return `${here}: works in ${def.where.map((w) => CONTEXT_LABEL[w]).join(', ')}`
  }
  return def.available ? def.available(state) : null
}

// ── The palette's ranking ───────────────────────────────────────────────

/** How well `haystack` matches `needle`: a prefix beats a substring beats a
 *  subsequence; 0 is no match. */
function score(haystack: string, needle: string): number {
  if (!needle) return 1
  const h = haystack.toLowerCase()
  const n = needle.toLowerCase()
  if (h.startsWith(n)) return 1000 + (n.length / h.length) * 100
  const idx = h.indexOf(n)
  if (idx >= 0) return 500 + (n.length / h.length) * 100 - idx
  let hi = 0
  for (let ni = 0; ni < n.length; ni++) {
    while (hi < h.length && h[hi] !== n[ni]) hi++
    if (hi >= h.length) return 0
    hi++
  }
  return 100
}

/** How well a command matches what was typed in the palette (0: not at all). */
export function rankCommand(def: Pick<CommandDef<never>, 'label' | 'group' | 'keywords'>, query: string): number {
  const q = query.trim()
  if (!q) return 1
  const label = score(def.label, q)
  const group = score(def.group, q) * 0.4
  const keyword = def.keywords && def.keywords.length > 0 ? Math.max(...def.keywords.map((k) => score(k, q))) * 0.6 : 0
  return Math.max(label, group, keyword)
}
