/**
 * The words a concept card puts on the card and on the board.
 *
 * "Build this one" never makes geometry in the app and never asks a language
 * model to: the card runs the recipe's kernel program deterministically
 * (`concept-run.ts`), and these say what happened -- building, built (with the
 * part and its kernel certificate on the board), refused (the translation's
 * reason, before any kernel call), or failed (the kernel's error, verbatim).
 * Only the built part carries a certificate; the concept never does.
 */

import { z } from 'zod'
import type { Concept, ConceptNumber, ConceptSet, Recipe } from './concept-recipe.ts'
import { importCertificateLine } from './import-certificate.ts'
import type { BuildProgress, ConceptBuildOutcome } from './concept-run.ts'

type Named = Pick<Concept, 'id' | 'title'>
type Recorded = Pick<Concept, 'id' | 'title' | 'recipe'>
/** A concept set as a build names it; `key` is `conceptSetKey` (computed when absent). */
export type SetLabel = Pick<ConceptSet, 'id' | 'title'> & { key?: string }

// ─── the build record: one build's outcome, kept on the board ─────────────
//
// A build's outcome is recorded IN the system line it posts, so it outlives
// the card's React state: after a reload the card finds it and shows the
// outcome instead of offering to build an identical second part. The record
// is a markdown link reference definition on the line's last line -- it
// renders nothing, survives every persistence path the text does, and is
// read back through a strict schema (a malformed one is ignored, never
// half-read). It is keyed by the concept set, the concept id and the recipe's
// fingerprint: a changed recipe ("B but stiffer") is a different concept.

const RECORD_LABEL = '[roshera:concept-build]: #'
const RECORD_RE = /^\[roshera:concept-build\]: #(\S+)$/gm

/** The labelled action that builds a concept once more, as a second, separate part. */
export const CONCEPT_BUILD_AGAIN_LABEL = 'Build again'

/** Keys sorted at every level, so key order never changes a fingerprint. */
function canonicalJson(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonicalJson).join(',')}]`
  if (v !== null && typeof v === 'object') {
    const o = v as Record<string, unknown>
    return `{${Object.keys(o)
      .filter((k) => o[k] !== undefined)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${canonicalJson(o[k])}`)
      .join(',')}}`
  }
  return JSON.stringify(v)
}

/** FNV-1a 32 of the recipe's canonical JSON, as 8 hex digits. */
export function recipeFingerprint(recipe: Recipe): string {
  const s = canonicalJson(recipe)
  let h = 0x811c9dc5
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i)
    h = Math.imul(h, 0x01000193) >>> 0
  }
  return h.toString(16).padStart(8, '0')
}

/**
 * Which concept set a record belongs to: its id when the agent gave one, else
 * the board line the set was posted on, else its title. Deterministic.
 */
export function conceptSetKey(set: Pick<ConceptSet, 'id' | 'title'>, lineId?: string): string {
  if (set.id) return `set:${set.id}`
  if (lineId) return `line:${lineId}`
  if (set.title) return `title:${set.title}`
  return 'untitled'
}

const recordSchema = z
  .object({
    v: z.literal(1),
    set: z.string().min(1),
    concept: z.string().min(1),
    recipe: z.string().regex(/^[0-9a-f]{8}$/),
    status: z.string().min(1),
  })
  .and(
    z.discriminatedUnion('kind', [
      z.object({ kind: z.literal('built'), part_id: z.number().int(), name: z.string().min(1) }),
      z.object({ kind: z.literal('refused') }),
      z.object({ kind: z.literal('failed') }),
    ]),
  )

/** What the board remembers of one build: its outcome and the words the card shows. */
export type ConceptBuildRecord =
  | { kind: 'built'; part_id: number; name: string; status: string }
  | { kind: 'refused'; status: string }
  | { kind: 'failed'; status: string }

/** The record of one outcome: what the board keeps of it. */
export function conceptBuildRecordOf(outcome: ConceptBuildOutcome): ConceptBuildRecord {
  const status = conceptBuildStatusText(outcome)
  return outcome.kind === 'built'
    ? { kind: 'built', part_id: outcome.part_id, name: outcome.name, status }
    : { kind: outcome.kind, status }
}

/** The record line for `outcome`. */
function recordLine(set: SetLabel, concept: Recorded, outcome: ConceptBuildOutcome): string {
  const payload = {
    v: 1,
    set: set.key ?? conceptSetKey(set),
    concept: concept.id,
    recipe: recipeFingerprint(concept.recipe),
    ...conceptBuildRecordOf(outcome),
  }
  return RECORD_LABEL + encodeURIComponent(JSON.stringify(payload))
}

/** The latest recorded build of one concept on the board, and how many parts it built. */
export interface FoundConceptBuild {
  record: ConceptBuildRecord
  /** Built records for this concept and recipe (each one a separate part). */
  builds: number
}

/**
 * The latest build record for concept `conceptId` of set `setKey` with recipe
 * `fingerprint`, read from the board's lines. Only system lines carry records
 * (the app posts them); an agent or a user quoting one does not count.
 */
export function findConceptBuild(
  lines: readonly { author: string; text: string }[],
  setKey: string,
  conceptId: string,
  fingerprint: string,
): FoundConceptBuild | null {
  let latest: ConceptBuildRecord | null = null
  let builds = 0
  for (const line of lines) {
    if (line.author !== 'system' || !line.text.includes(RECORD_LABEL)) continue
    for (const m of line.text.matchAll(RECORD_RE)) {
      let json: unknown
      try {
        json = JSON.parse(decodeURIComponent(m[1]))
      } catch {
        continue
      }
      const r = recordSchema.safeParse(json)
      if (!r.success) continue
      const d = r.data
      if (d.set !== setKey || d.concept !== conceptId || d.recipe !== fingerprint) continue
      latest =
        d.kind === 'built'
          ? { kind: 'built', part_id: d.part_id, name: d.name, status: d.status }
          : { kind: d.kind, status: d.status }
      if (d.kind === 'built') builds += 1
    }
  }
  return latest === null ? null : { record: latest, builds }
}

/** What the card's build control is showing: nothing yet, a build running, or a recorded outcome. */
export type ConceptBuildView =
  | { kind: 'idle' }
  | { kind: 'building'; progress: BuildProgress | null }
  | ({ kind: 'done' } & FoundConceptBuild)

export interface ConceptBuildControl {
  primary: { label: string; enabled: boolean }
  /** Whether "Build again" is offered: a second, separate part, asked for by name. */
  again: boolean
  status: string | null
}

/**
 * The card's build control. `live`: the card sits on the live board, where a
 * build can run. A recorded outcome disables the build button for good;
 * building once more is the separate "Build again" -- never offered after a
 * refusal, which the fixed translation would only repeat.
 */
export function conceptBuildControl(view: ConceptBuildView, live: boolean): ConceptBuildControl {
  switch (view.kind) {
    case 'idle':
      return { primary: { label: 'Build this one', enabled: live }, again: false, status: null }
    case 'building':
      return { primary: { label: 'building…', enabled: false }, again: false, status: conceptBuildStatusText(view) }
    case 'done': {
      const many = view.builds > 1 ? ` — ${view.builds} parts built from this recipe on this board` : ''
      return {
        primary: { label: view.record.kind, enabled: false },
        again: live && view.record.kind !== 'refused',
        status: view.record.status + many,
      }
    }
  }
}

/** The built part's name: what it is, and which concept it came from. */
export function conceptPartName(concept: Named): string {
  return `${concept.title} (concept ${concept.id})`.slice(0, 200)
}

function conceptLabel(set: SetLabel, concept: Named): string {
  const from = set.id ? ` (concept set ${set.id})` : set.title ? ` (concept set "${set.title}")` : ''
  return `Concept ${concept.id} — "${concept.title}"${from}`
}

const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`

/** One short status line under the card's Build button. */
export function conceptBuildStatusText(state: { kind: 'building'; progress: BuildProgress | null } | ConceptBuildOutcome): string {
  switch (state.kind) {
    case 'building': {
      const p = state.progress
      if (!p) return 'building in the kernel…'
      if (p.tool === 'certificate') return `built ${plural(p.total, 'op')}; reading the kernel certificate…`
      return `building — op ${p.step + 1} of ${p.total}: ${p.tool}`
    }
    case 'built': {
      // The verdict itself is the certificate card's to show; only a defect or
      // a missing read is said here, so "built" never reads as a pass.
      const sound = state.perception?.cert?.sound
      const cert =
        sound === false
          ? 'the kernel certifies it UNSOUND — see its certificate on the board'
          : sound === true
            ? 'its kernel certificate is on the board'
            : 'its kernel certificate could not be read'
      return `built: ${state.name} (part ${state.part_id}) — ${cert}`
    }
    case 'refused':
      return `refused before any kernel call: ${state.reason}`
    case 'failed':
      return state.at === null
        ? `failed after all ${plural(state.total, 'op')}: ${state.error}`
        : `failed at op ${state.at + 1} of ${state.total} (${state.tool}): ${state.error}` +
            (state.completed > 0 ? ` — the ${plural(state.completed, 'op')} before it are applied in the kernel, nothing undone` : '')
  }
}

/**
 * The Blackboard line a build posts: for a built part, its kernel certificate
 * card; always ending in the build record (renders nothing) the card reads back.
 */
export function conceptBoardLine(set: SetLabel, concept: Recorded, outcome: ConceptBuildOutcome): string {
  const label = conceptLabel(set, concept)
  const record = recordLine(set, concept, outcome)
  switch (outcome.kind) {
    case 'built': {
      const head =
        `${label}: built from its recipe by the card, deterministically — ${plural(outcome.ops, 'kernel op')}, ` +
        `part ${outcome.part_id}.` +
        (outcome.name_error ? ` Naming it was refused: ${outcome.name_error}` : '')
      return `${head}\n\n${importCertificateLine(outcome.name, outcome.part_id, outcome.perception)}\n\n${record}`
    }
    case 'refused':
      return `${label}: not built — refused before any kernel call: ${outcome.reason}\n\n${record}`
    case 'failed':
      return `${label}: the build ${conceptBuildStatusText(outcome)}\n\n${record}`
  }
}

/** Three significant figures, no trailing zeros, no exponent for sizes we meet. */
export function fmtEstimate(v: number): string {
  if (!Number.isFinite(v)) return String(v)
  if (v === 0) return '0'
  const a = Math.abs(v)
  const digits = a >= 100 ? 0 : a >= 10 ? 1 : a >= 1 ? 2 : Math.min(6, 2 - Math.floor(Math.log10(a)))
  return v.toFixed(digits).replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '')
}

/** One agent-sent number, always as an estimate with how it was obtained. */
export function conceptNumberText(n: ConceptNumber): string {
  const value = typeof n.value === 'number' ? fmtEstimate(n.value) : n.value
  return `${n.label} ${value}${n.unit ? ` ${n.unit}` : ''} · estimate, ${n.basis}`
}

/** The volume / mass estimate from sampling the recipe's field. */
export function sizeEstimateText(volumeMm3: number, massG: number | null): string {
  const size = massG !== null ? `${fmtEstimate(massG)} g` : `${fmtEstimate(volumeMm3 / 1000)} cm³`
  return size
}
