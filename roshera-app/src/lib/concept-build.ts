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

import type { Concept, ConceptNumber, ConceptSet } from './concept-recipe.ts'
import { importCertificateLine } from './import-certificate.ts'
import type { BuildProgress, ConceptBuildOutcome } from './concept-run.ts'

type Named = Pick<Concept, 'id' | 'title'>
type SetLabel = Pick<ConceptSet, 'id' | 'title'>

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

/** The Blackboard line a build posts: for a built part, its kernel certificate card. */
export function conceptBoardLine(set: SetLabel, concept: Named, outcome: ConceptBuildOutcome): string {
  const label = conceptLabel(set, concept)
  switch (outcome.kind) {
    case 'built': {
      const head =
        `${label}: built from its recipe by the card, deterministically — ${plural(outcome.ops, 'kernel op')}, ` +
        `part ${outcome.part_id}.` +
        (outcome.name_error ? ` Naming it was refused: ${outcome.name_error}` : '')
      return `${head}\n\n${importCertificateLine(outcome.name, outcome.part_id, outcome.perception)}`
    }
    case 'refused':
      return `${label}: not built — refused before any kernel call: ${outcome.reason}`
    case 'failed':
      return `${label}: the build ${conceptBuildStatusText(outcome)}`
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
