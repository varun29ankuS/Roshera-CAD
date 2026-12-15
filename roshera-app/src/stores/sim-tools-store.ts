/**
 * The Simulate workspace's study panel, as the ribbon's Simulate commands
 * reach it.
 *
 * The study itself is `./sim-store` (its steps, set-up, mesh and result),
 * which the commands read and set directly. What only the panel can do --
 * start picking faces for a new support or load, make the mesh, run the
 * study -- it REGISTERS here while it is mounted and withdraws when it goes,
 * so a ribbon command runs the very handler the panel's own button runs
 * (as the Drawing workspace does, `./drawing-sheet-store`).
 */

import { create } from 'zustand'
import type { Spread, SupportKind } from '@/lib/sim'

/** What the study panel does, as its own buttons do it. */
export interface SimHandlers {
  /** Add a support of this kind and start picking its faces. */
  addSupport: (kind: SupportKind) => void
  /** Add a force spread this way and start picking its faces. */
  addLoad: (spread: Spread) => void
  /** Add a finer-mesh region and start picking its faces. */
  addFiner: () => void
  makeMesh: () => void
  run: () => void
  /** Leave the result and go back to the set-up. */
  changeSetup: () => void
}

interface SimToolsState {
  handlers: SimHandlers | null
  /** A mesh or a run is under way. */
  busy: boolean
  setHandlers: (handlers: SimHandlers | null) => void
  setBusy: (busy: boolean) => void
}

export const useSimToolsStore = create<SimToolsState>((set, get) => ({
  handlers: null,
  busy: false,
  setHandlers: (handlers) => set({ handlers }),
  setBusy: (busy) => {
    if (get().busy !== busy) set({ busy })
  },
}))
