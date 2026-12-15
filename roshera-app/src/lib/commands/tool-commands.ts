/**
 * Which ribbon command opened each tool panel, so the ribbon can show that
 * command pressed while its panel is open (Varun 2026-12-15: "whats the
 * visual feedback for the user?" -- picking Fillet opened its panel, but
 * nothing on the ribbon said which tool you were in). Pinned against the
 * command runs in `app.ts` by test/tool-feedback.test.mjs.
 * Dependency free (types only), so the tests read it.
 */
import type { ToolId } from '../../stores/tool-store.ts'
import type { CommandId } from './catalog.ts'

export const TOOL_COMMANDS: Record<ToolId, CommandId> = {
  'new-sketch': 'sketch.new',
  extrude: 'model.extrude',
  'press-pull': 'model.press-pull',
  fillet: 'model.fillet',
  'fillet-variable': 'model.fillet-variable',
  'fillet-linear': 'model.fillet-linear',
  'fillet-stations': 'model.fillet-stations',
  chamfer: 'model.chamfer',
  shell: 'model.shell',
  mirror: 'pattern.mirror',
  'pattern-circular': 'pattern.circular',
  'pattern-linear': 'pattern.linear',
}

/** The command whose tool panel is open, if any. */
export function commandOfTool(tool: ToolId | string | null): CommandId | null {
  return tool ? ((TOOL_COMMANDS as Record<string, CommandId>)[tool] ?? null) : null
}
