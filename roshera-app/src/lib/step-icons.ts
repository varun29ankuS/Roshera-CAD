/**
 * The icon each Blackboard step row leads with (round B1, 2026-12-21). One
 * picture per operation, the SAME one the ribbon draws (Varun 12-21:
 * "Blue-and-amber everywhere"): a step names its ribbon command, and the row
 * draws that command's icon. The two operations no ribbon tool draws --
 * checking the part and a GD&T datum -- have their own glyphs in the same
 * language (`lib/model-glyphs.ts` `board.check`, `board.datum`). Types only,
 * so the tests read it.
 */

import type { CommandId } from './commands/catalog.ts'
import type { ModelGlyphName } from './model-glyphs.ts'
import type { UiIconName } from '../components/ui/icon-manifest.ts'
import type { StepOp, StepStatus } from './blackboard-cards.ts'

export type StepIconRef = { command: CommandId } | { solid: ModelGlyphName } | { ui: UiIconName }

export const STEP_ICON: Record<StepOp, StepIconRef> = {
  box: { command: 'create.box' },
  cylinder: { command: 'create.cylinder' },
  sphere: { command: 'create.sphere' },
  cone: { command: 'create.cone' },
  torus: { command: 'create.torus' },
  sketch: { command: 'sketch.new' },
  extrude: { command: 'model.extrude' },
  revolve: { command: 'model.revolve' },
  hole: { command: 'model.hole' },
  fillet: { command: 'model.fillet' },
  chamfer: { command: 'model.chamfer' },
  shell: { command: 'model.shell' },
  union: { command: 'boolean.union' },
  subtract: { command: 'boolean.subtract' },
  intersect: { command: 'boolean.intersect' },
  'pattern-circular': { command: 'pattern.circular' },
  'pattern-linear': { command: 'pattern.linear' },
  mirror: { command: 'pattern.mirror' },
  move: { command: 'tool.move' },
  check: { solid: 'board.check' },
  measure: { command: 'inspect.measure' },
  section: { command: 'inspect.section' },
  datum: { solid: 'board.datum' },
  drawing: { command: 'workspace.drawing' },
  import: { command: 'file.import-step' },
  export: { command: 'file.export.step' },
  dfm: { command: 'workspace.dfm' },
  other: { ui: 'wrench' },
}

/** The status glyph at the row's end, and the word a screen reader hears. */
export const STEP_STATUS_ICON: Record<StepStatus, { ui: UiIconName; word: string }> = {
  done: { ui: 'check', word: 'done' },
  refused: { ui: 'ban', word: 'refused' },
  failed: { ui: 'x-circle', word: 'failed' },
  running: { ui: 'loader', word: 'running' },
  unsure: { ui: 'alert', word: 'could not be decided' },
  unchecked: { ui: 'square-dashed', word: 'not checked' },
}

/** A row that needs the engineer: drawn with the amber or red rule. */
export function isLoudStep(status: StepStatus): boolean {
  return status === 'refused' || status === 'failed' || status === 'unsure'
}
