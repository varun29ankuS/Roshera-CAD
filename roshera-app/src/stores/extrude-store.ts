import { create } from 'zustand'

/**
 * The face the Extrude tool pushes or pulls: the face arrow publishes the
 * face it sits on. The distance, the preview and the commit belong to the
 * tool (`lib/tools/tools.ts`, `stores/tool-store`), one value for the panel,
 * the box on the model and the arrow alike.
 */
export interface ExtrudeTarget {
  objectId: string
  faceId: number
  /** The direction the arrow points (the face's outward normal). */
  axis: [number, number, number]
  /** Where the arrow stands: the face's centre (world mm). */
  origin: [number, number, number]
}

interface ExtrudeState {
  target: ExtrudeTarget | null
  setTarget: (t: ExtrudeTarget | null) => void
}

export const useExtrudeStore = create<ExtrudeState>((set) => ({
  target: null,
  setTarget: (target) => set({ target }),
}))
