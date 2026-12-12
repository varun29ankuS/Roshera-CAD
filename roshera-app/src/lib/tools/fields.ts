/**
 * A tool's fields, read once (step 1 of the parity build order, 2026-12-12).
 *
 * Every modelling tool is its fields, what it needs picked, a preview and a
 * commit (`./tools.ts`). The panel and the value box on the model both type
 * into the same text, and this reads it: a value, or the plain-words reason
 * it cannot be used -- which is also why OK is off. Studied in SolidCraft
 * 0.62: one value per field, edited from the panel, the box on the model or
 * a handle, always the same number.
 *
 * Dependency free (`test/tool-fields.test.mjs`).
 */

/** A length in mm, an angle in degrees, a whole count, or a fraction from
 *  0 to 1 (a station along an edge). */
export type NumberKind = 'length' | 'angle' | 'count' | 'ratio'

export interface NumberField {
  key: string
  label: string
  kind: NumberKind
  initial: number
  min?: number
  max?: number
}

export interface ChoiceField {
  key: string
  label: string
  kind: 'choice'
  initial: string
  options: readonly (readonly [value: string, label: string])[]
}

export type FieldDef = NumberField | ChoiceField

export type Values = Record<string, number | string>

/** The unit a field's number is in, as the panel prints it. */
export function unitOf(kind: FieldDef['kind']): string {
  return kind === 'length' ? 'mm' : kind === 'angle' ? '°' : ''
}

/** One field's text, read: its value, or why it cannot be used. */
export function readField(f: FieldDef, text: string): { value: number | string; reason?: undefined } | { reason: string; value?: undefined } {
  const t = text.trim()
  if (f.kind === 'choice') {
    return f.options.some(([v]) => v === t) ? { value: t } : { reason: `Pick ${article(f.label)}` }
  }
  if (t === '') return { reason: `Type the ${f.label.toLowerCase()}` }
  const n = Number(t.replace(/\s*(mm|°|deg)$/i, ''))
  if (!Number.isFinite(n)) return { reason: `${f.label} is not a number` }
  const unit = unitOf(f.kind)
  const shown = (v: number) => (unit === '°' ? `${v}°` : unit ? `${v} ${unit}` : `${v}`)
  if (f.kind === 'count' && !Number.isInteger(n)) return { reason: `${f.label} must be a whole number` }
  if (f.kind === 'ratio') {
    if (n < 0) return { reason: `${f.label} must be at least 0` }
    if (n > 1) return { reason: `${f.label} must be at most 1` }
    return { value: n }
  }
  if (f.min === undefined && n <= 0) return { reason: `${f.label} must be more than ${shown(0)}` }
  if (f.min !== undefined && n < f.min) return { reason: `${f.label} must be at least ${shown(f.min)}` }
  if (f.max !== undefined && n > f.max) return { reason: `${f.label} must be at most ${shown(f.max)}` }
  return { value: n }
}

/** A tool's values from its fields' texts (a field never typed into is its
 *  initial value), or the first field that cannot be used and why. */
export function readValues(fields: readonly FieldDef[], texts: Readonly<Record<string, string>>): { values: Values } | { key: string; reason: string } {
  const values: Values = {}
  for (const f of fields) {
    const read = readField(f, texts[f.key] ?? String(f.initial))
    if (read.reason !== undefined) return { key: f.key, reason: read.reason }
    values[f.key] = read.value
  }
  return { values }
}

/** What Esc does now: SolidCraft peels one layer per press -- an open tool
 *  first, then the selection. */
export function escapeStep(state: { toolOpen: boolean }): 'close-tool' | 'deselect' {
  return state.toolOpen ? 'close-tool' : 'deselect'
}

function article(label: string): string {
  const l = label.toLowerCase()
  return /^[aeiou]/.test(l) ? `an ${l}` : `a ${l}`
}
