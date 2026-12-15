/**
 * The open drawing sheet, as the ribbon's Drawing commands reach it.
 *
 * The sheet's handlers -- add a view, change the projection, export, open
 * the title block -- live with the sheet in the Drawing workspace
 * (`components/panels/DrawingsWorkspace`), which owns its state and its
 * requests. The registry's commands (`lib/commands/app`) are module-level, so
 * the workspace REGISTERS those handlers here while a sheet is open and
 * withdraws them when it closes or the document changes; a command runs the
 * very same handler a button on the sheet runs, never a second copy of it.
 *
 * It also holds the sheet tool in force (Measure, Add dimension), which the
 * ribbon shows pressed and the sheet's clicks go to, and whether the sheet
 * size control is open (the ribbon's Sheet size opens the same control).
 */

import { create } from 'zustand'
import type { DrawingFormat, ProjectionAngle } from '@/lib/drawings-api'
import type { ViewPreset } from '@/lib/sheet-contents'
import type { SheetTool } from '@/lib/sheet-measure'

export type { SheetTool }

/** What the open sheet does, as its own controls do it. */
export interface SheetHandlers {
  addView: (kind: ViewPreset) => void
  toggleHiddenLines: () => void
  removeSelectedView: () => void
  setProjection: (projection: ProjectionAngle) => void
  toggleTitleBlock: () => void
  /** Open the sheet size and scale control (or say why it cannot). */
  openSheetSize: () => void
  download: (format: DrawingFormat) => void
  check: () => void
  /** Say something about the sheet in its notice (what to click next). */
  hint: (text: string) => void
}

/** The open sheet, as the commands' availability reads it. */
export interface OpenSheet {
  id: string
  views: number
  viewSelected: boolean
  /** The projections already on the sheet. */
  viewKinds: readonly string[]
  projection: ProjectionAngle
  titleBlockOpen: boolean
}

interface DrawingSheetState {
  sheet: OpenSheet | null
  handlers: SheetHandlers | null
  tool: SheetTool | null
  sizeOpen: boolean
  /** The workspace says what is open (null: nothing). */
  setSheet: (sheet: OpenSheet | null) => void
  setHandlers: (handlers: SheetHandlers | null) => void
  setTool: (tool: SheetTool | null) => void
  setSizeOpen: (open: boolean) => void
}

const sameSheet = (a: OpenSheet | null, b: OpenSheet | null) =>
  a === b ||
  (a !== null &&
    b !== null &&
    a.id === b.id &&
    a.views === b.views &&
    a.viewSelected === b.viewSelected &&
    a.viewKinds.join() === b.viewKinds.join() &&
    a.projection === b.projection &&
    a.titleBlockOpen === b.titleBlockOpen)

export const useDrawingSheetStore = create<DrawingSheetState>((set, get) => ({
  sheet: null,
  handlers: null,
  tool: null,
  sizeOpen: false,
  setSheet: (sheet) => {
    if (sameSheet(get().sheet, sheet)) return
    // Another sheet (or none): the tool and the size control were about the
    // one that was open.
    if (get().sheet?.id !== sheet?.id) set({ sheet, tool: null, sizeOpen: false })
    else set({ sheet })
  },
  setHandlers: (handlers) => set({ handlers }),
  setTool: (tool) => set({ tool }),
  setSizeOpen: (sizeOpen) => {
    if (get().sizeOpen !== sizeOpen) set({ sizeOpen })
  },
}))

/** The same tool, chosen again, is put down; another replaces it. */
export function toggleSheetTool(tool: SheetTool): void {
  const s = useDrawingSheetStore.getState()
  const now = s.tool
  s.setTool(now && now.kind === tool.kind && now.mode === tool.mode ? null : tool)
}
