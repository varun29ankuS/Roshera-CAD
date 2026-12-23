/**
 * The checks on the DFM workspace's ribbon (Varun 2026-12-15: "no ribbons for
 * ... DFM?"): what a manufacturing engineer looks for -- draft, wall
 * thickness, overhang, hole depth, tool access -- each one or more of the
 * kernel's rules (`./dfm` RULES), in whichever process checks it.
 *
 * A check shows its finding on the part when the report on screen has it
 * (the one to fix first, then one that could not be checked, then a pass),
 * and otherwise says which process checks it. It never runs a process of its
 * own choosing and never shows a verdict the kernel did not give.
 *
 * Dependency free but for `./dfm` (`test/dfm-checks.test.mjs`).
 */

import { DFM_PROCESSES, type DfmPackParams, type DfmReport, type DfmVerdict } from './dfm.ts'

/** [check, label, the kernel's rules it shows]. */
export const DFM_CHECK_LIST = [
  ['draft', 'Draft', ['mold.draft', 'cast.draft']],
  ['undercut', 'Undercut', ['mold.undercut']],
  ['side-action', 'Side action', ['mold.side_action', 'cast.side_core']],
  ['trapped-core', 'Trapped core', ['mold.trapped_core', 'cast.trapped_core']],
  ['sharp-corner', 'Sharp inside corners', ['mold.sharp_internal_corner', 'cast.internal_fillet']],
  ['wall', 'Wall thickness', ['fdm.min_wall', 'cnc.min_wall', 'turn.min_wall', 'cast.min_wall', 'cast.max_wall', 'sheet.uniform_thickness']],
  ['corner-radius', 'Inside corner radius', ['cnc.internal_corner_radius', 'cnc.corner_reach']],
  ['hole-depth', 'Hole depth (L/D)', ['cnc.hole_depth_ratio', 'turn.bore_depth_ratio']],
  ['hole-size', 'Smallest hole', ['cnc.min_hole_diameter', 'fdm.min_bore', 'cast.cored_hole']],
  ['drill-size', 'Standard drill sizes', ['cnc.standard_drill_size']],
  ['tool-access', 'Tool access', ['cnc.hole_access']],
  ['blind-floor', 'Blind hole floor', ['cnc.blind_hole_floor']],
  ['turnable', 'Turnable faces', ['turn.axisymmetry']],
  ['overhang', 'Overhang', ['fdm.overhang']],
  ['trapped-volume', 'Trapped volume', ['fdm.trapped_volume']],
  ['bend-radius', 'Bend radius', ['sheet.bend_radius']],
  ['hole-edge', 'Hole to edge or bend', ['sheet.hole_to_edge', 'sheet.hole_to_bend']],
  ['flange', 'Flange length', ['sheet.flange_length']],
  ['unfold', 'Unfoldable', ['sheet.developable']],
] as const

export type DfmCheck = (typeof DFM_CHECK_LIST)[number][0]

/** The kernel's rules a check shows. */
export function rulesOf(check: DfmCheck): readonly string[] {
  return DFM_CHECK_LIST.find(([id]) => id === check)?.[2] ?? []
}

/** A rule's process, from its pack prefix. */
const PACK_OF: Record<string, DfmPackParams['pack']> = {
  fdm: 'fdm',
  mold: 'injection_molding',
  cnc: 'cnc_3_axis',
  turn: 'cnc_turning',
  sheet: 'sheet_metal',
  cast: 'casting',
}

/** The processes that check it, in the order the panel lists them. */
export function processesFor(check: DfmCheck): string[] {
  const packs = new Set(rulesOf(check).map((r) => PACK_OF[r.split('.')[0]]))
  return DFM_PROCESSES.filter((p) => packs.has(p.pack)).map((p) => p.label)
}

const RANK: Record<DfmVerdict['kind'], number> = { violation: 0, unverifiable: 1, pass: 2, not_applicable: 3 }

/** The rule to show for a check: the one to fix first, else one that could
 *  not be checked, else a pass, else one with nothing to check; null when the report has none of them. */
export function checkFinding(report: Pick<DfmReport, 'verdicts'> | null, check: DfmCheck): string | null {
  if (!report) return null
  const rules = rulesOf(check)
  const held = report.verdicts.filter((v) => rules.includes(v.rule))
  held.sort((a, b) => RANK[a.verdict.kind] - RANK[b.verdict.kind])
  return held[0]?.rule ?? null
}

/** Why a check cannot show a finding, or null when it can. */
export function checkRefusal(report: Pick<DfmReport, 'pack' | 'verdicts'> | null, check: DfmCheck): string | null {
  if (!report) return 'Run a check first (Process › Run check)'
  if (checkFinding(report, check)) return null
  const ran = DFM_PROCESSES.find((p) => p.pack === report.pack)?.label ?? 'This process'
  const others = processesFor(check)
  const which = others.length <= 1 ? others.join('') : `${others.slice(0, -1).join(', ')} or ${others[others.length - 1]}`
  return `${ran} does not check this: ${which} does`
}
