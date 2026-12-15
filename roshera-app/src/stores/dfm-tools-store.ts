/**
 * The DFM workspace's panel, as the ribbon's DFM commands reach it.
 *
 * The process chosen lives here (it was the panel's own state), so the
 * ribbon's process buttons and the panel's Process list are one choice. The
 * report and the finding in focus are `./dfm-store`. Running the check needs
 * the panel's settings (nozzle, draft, setups), so the panel REGISTERS its
 * run here while it is mounted and says which part it shows and whether a
 * check is running; a ribbon command runs the very handler the panel's Run
 * check button runs (as the Drawing workspace does, `./drawing-sheet-store`).
 */

import { create } from 'zustand'
import type { DfmPackParams } from '@/lib/dfm'

export interface DfmHandlers {
  run: () => void
}

interface DfmToolsState {
  pack: DfmPackParams['pack']
  handlers: DfmHandlers | null
  /** The part the panel shows (scene id), or null when there is none. */
  partId: string | null
  running: boolean
  /** The panel's settings for the process are complete (a nozzle, a draft,
   *  a tool size typed as numbers). */
  settingsOk: boolean
  setPack: (pack: DfmPackParams['pack']) => void
  setHandlers: (handlers: DfmHandlers | null) => void
  setStatus: (partId: string | null, running: boolean, settingsOk: boolean) => void
}

export const useDfmToolsStore = create<DfmToolsState>((set, get) => ({
  pack: 'cnc_3_axis',
  handlers: null,
  partId: null,
  running: false,
  settingsOk: true,
  setPack: (pack) => set({ pack }),
  setHandlers: (handlers) => set({ handlers }),
  setStatus: (partId, running, settingsOk) => {
    const now = get()
    if (now.partId !== partId || now.running !== running || now.settingsOk !== settingsOk) set({ partId, running, settingsOk })
  },
}))
