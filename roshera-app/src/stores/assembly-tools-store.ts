/**
 * The Assembly workspace, as the ribbon's Assembly commands reach it.
 *
 * The Assembly card (`components/panels/AssemblyWorkspace`) owns the open
 * assembly's requests -- make one, place a part, remove one, solve, check
 * clearance. The registry's commands (`lib/commands/app`) are module-level,
 * so the card REGISTERS those handlers here while it is mounted and
 * withdraws them when it goes; a ribbon command runs the very handler the
 * card's own button runs, never a second copy of it (as the Drawing
 * workspace does, `./drawing-sheet-store`).
 *
 * It also holds what the ribbon shows pressed and the card shows open: the
 * mate being added (its tool and step, `lib/assembly-tools`) and whether the
 * joint drive is open.
 */

import { create } from 'zustand'
import type { MateStep, MateToolId } from '@/lib/assembly-tools'

/** What the Assembly card does, as its own controls do it. */
export interface AssemblyHandlers {
  newAssembly: () => void
  /** Open the card's list of the document's parts to place. */
  openAddPart: () => void
  removeInstance: (instanceId: string) => void
  /** Start adding a mate of this kind: a face on each part, then its value. */
  startMate: (tool: MateToolId) => void
  /** Open the joint drive. */
  openDrive: () => void
  solve: () => void
  /** Clearance through every free motion. */
  check: () => void
}

interface AssemblyToolsState {
  handlers: AssemblyHandlers | null
  /** The mate being added, or null. */
  mate: MateStep | null
  /** The joint drive is open in the card. */
  drive: boolean
  setHandlers: (handlers: AssemblyHandlers | null) => void
  setMate: (mate: MateStep | null) => void
  setDrive: (open: boolean) => void
}

export const useAssemblyToolsStore = create<AssemblyToolsState>((set) => ({
  handlers: null,
  mate: null,
  drive: false,
  setHandlers: (handlers) => set({ handlers }),
  setMate: (mate) => set({ mate }),
  setDrive: (drive) => set({ drive }),
}))

/** The mate tool being added, if one was chosen (the card's + chooses last). */
export function mateToolOf(step: MateStep | null): MateToolId | null {
  if (!step || step.step === 'busy' || step.step === 'kind') return null
  return step.tool
}
