/**
 * The steps a tool just made, handed from the tree (which works out what is
 * new: lib/fresh-rows) to the viewport, which flashes their faces once.
 */
import { create } from 'zustand'

export const useFreshSteps = create<{
  anchors: number[]
  /** When they were made (performance.now()); a new flash restarts. */
  at: number
  flash: (anchors: number[]) => void
}>((set) => ({ anchors: [], at: 0, flash: (anchors) => set({ anchors, at: performance.now() }) }))
