import { create } from 'zustand'
import type { PreviewMesh } from '@/lib/face-extrude'

/**
 * The open modelling tool (step 1 of the parity build order, 2026-12-12):
 * which tool, the text of each of its fields -- one text per field, typed in
 * the panel, in the box on the model or set by a handle -- and its preview.
 * What each tool is and does lives in `lib/tools/tools.ts`; this holds state.
 */
export type ToolId =
  | 'new-sketch'
  | 'extrude'
  | 'press-pull'
  | 'fillet'
  | 'fillet-variable'
  | 'fillet-linear'
  | 'fillet-stations'
  | 'chamfer'
  | 'shell'
  | 'mirror'
  | 'pattern-linear'
  | 'pattern-circular'

export type ToolStatus = 'idle' | 'previewing' | 'no-shape' | 'committing'

interface ToolState {
  id: ToolId | null
  texts: Record<string, string>
  status: ToolStatus
  /** The kernel's reason the last commit or preview was refused. */
  error: string | null
  preview: PreviewMesh | null
  /** Bumped on every open and close, so a late answer for an earlier
   *  opening is dropped. */
  epoch: number
  start: (id: ToolId, texts: Record<string, string>) => void
  setText: (key: string, text: string) => void
  setStatus: (status: ToolStatus, error?: string | null) => void
  setPreview: (preview: PreviewMesh | null) => void
  end: () => void
}

export const useToolStore = create<ToolState>((set) => ({
  id: null,
  texts: {},
  status: 'idle',
  error: null,
  preview: null,
  epoch: 0,
  start: (id, texts) => set((s) => ({ id, texts, status: 'idle', error: null, preview: null, epoch: s.epoch + 1 })),
  setText: (key, text) => set((s) => ({ texts: { ...s.texts, [key]: text }, error: null })),
  setStatus: (status, error) => set(error === undefined ? { status } : { status, error }),
  setPreview: (preview) => set({ preview }),
  end: () => set((s) => ({ id: null, texts: {}, status: 'idle', error: null, preview: null, epoch: s.epoch + 1 })),
}))
