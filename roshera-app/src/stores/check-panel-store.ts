/**
 * Whether the DFM or Simulate workspace's panel is open. It was the app
 * shell's own state; the ribbon's DFM and Simulate commands act in that
 * panel (a support's faces are picked there, a finding is listed there), so
 * a command opens it first -- never face picking behind a closed panel.
 */

import { create } from 'zustand'

interface CheckPanelState {
  open: boolean
  setOpen: (open: boolean) => void
}

export const useCheckPanelStore = create<CheckPanelState>((set, get) => ({
  open: true,
  setOpen: (open) => {
    if (get().open !== open) set({ open })
  },
}))
