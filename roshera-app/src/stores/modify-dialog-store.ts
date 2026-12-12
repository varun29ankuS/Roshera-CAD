import { create } from 'zustand'
import type { ModifyMode } from '@/components/panels/ModifyDialog'

/**
 * Which modify tool panel is open (fillet, its variants, chamfer, shell), if
 * any. A store, not a surface's local state, so every surface and the agent
 * open the same panel through the command registry (lib/commands).
 */
export const useModifyDialogStore = create<{
  mode: ModifyMode | null
  open: (mode: ModifyMode) => void
  close: () => void
}>((set) => ({
  mode: null,
  open: (mode) => set({ mode }),
  close: () => set({ mode: null }),
}))
