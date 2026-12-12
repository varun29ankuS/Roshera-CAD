/**
 * The app's commands, as data (U1, vault specs/2026-12-12-command-registry-u1.md):
 * every action once -- its id, its one label, where it applies, its keys and
 * why it is unavailable. What each does is bound by id in `./app.ts`; the
 * surfaces (palette and keyboard now; ribbon, menus and the agent next) are
 * generated from this list.
 *
 * Each entry keeps the most evolved of the versions the surfaces used to
 * carry (Varun 2026-12-12: "remove the non used ones ... keep the evolved
 * ones"): one undo (the history strip had its own), one export (three
 * wrappers, three labels, two orders), one import (two that behaved
 * differently).
 *
 * Dependency free, so the tests read the real list
 * (`test/command-catalog.test.mjs`).
 */

import type { CommandDef, CommandState, Context } from './core.ts'
import { WORKSPACES, type WorkspaceId } from '../workspaces.ts'
import { viewShortcuts, type StandardView } from '../view-shortcuts.ts'

/** What the availability rules read: a snapshot of the app. */
export interface AppState extends CommandState {
  /** Parts selected in the scene. */
  selectedParts: number
  /** Parts in the document. */
  parts: number
}

/** Everywhere: every workspace and the sketch. */
export const EVERYWHERE: readonly Context[] = ['part', 'assembly', 'drawing', 'dfm', 'simulate', 'sketch']
/** Where the app's undo changes the document's history (a sketch has its
 *  own Ctrl+Z, for the sketch). */
export const HISTORY: readonly Context[] = ['part', 'assembly', 'drawing', 'dfm', 'simulate']
/** Where the part scene is on screen and takes its keys: not the Drawing
 *  workspace (its Delete removes a view, never the parked scene's parts --
 *  `lib/workspaces` `sceneShortcutApplies`), not while sketching. */
export const SCENE: readonly Context[] = ['part', 'assembly', 'dfm', 'simulate']

export const VIEWS = [
  ['front', 'Front'],
  ['back', 'Back'],
  ['left', 'Left'],
  ['right', 'Right'],
  ['top', 'Top'],
  ['bottom', 'Bottom'],
  ['isometric', 'Isometric'],
] as const satisfies readonly (readonly [StandardView, string])[]

export const PICKS = [
  ['object', 'Part', '1'],
  ['face', 'Face', '2'],
  ['edge', 'Edge', '3'],
  ['vertex', 'Vertex', '4'],
] as const

export const EXPORTS = ['STEP', 'STL', 'OBJ', 'ROS'] as const

/** Every command id. */
export type CommandId =
  | 'palette.open'
  | `workspace.${WorkspaceId}`
  | 'file.new'
  | 'file.import-step'
  | `file.export.${Lowercase<(typeof EXPORTS)[number]>}`
  | 'file.delete-all-parts'
  | 'file.demos'
  | 'edit.undo'
  | 'edit.redo'
  | 'edit.delete'
  | 'edit.select-all'
  | 'edit.deselect'
  | `view.${StandardView}`
  | 'view.focus'
  | 'view.grid'
  | `pick.${Lowercase<(typeof PICKS)[number][1]>}`
  | 'tool.select'
  | 'tool.move'
  | 'tool.rotate'
  | 'tool.transform-space'
  | 'sketch.new'
  | 'help.getting-started'
  | 'theme.toggle'

export interface CatalogEntry extends CommandDef<AppState> {
  id: CommandId
}

const needsSelection = (s: AppState) => (s.selectedParts === 0 ? 'Select a part first' : null)
const needsParts = (s: AppState) => (s.parts === 0 ? 'This document has no parts yet' : null)

export const CATALOG: readonly CatalogEntry[] = [
  { id: 'palette.open', label: 'Search commands', group: 'Help', where: EVERYWHERE, shortcuts: ['Ctrl+K'], whileTyping: true, keywords: ['commands', 'find', 'search'] },

  ...WORKSPACES.map((w): CatalogEntry => ({ id: `workspace.${w.id}`, label: `Switch to ${w.label}`, group: 'Workspace', where: EVERYWHERE, keywords: ['mode', 'workspace', w.id] })),

  { id: 'file.new', label: 'New document', group: 'File', where: EVERYWHERE, keywords: ['new project', 'fresh', 'blank'] },
  { id: 'file.import-step', label: 'Import STEP…', group: 'File', where: EVERYWHERE, keywords: ['open', 'step', 'stp', 'load'] },
  ...EXPORTS.map(
    (fmt): CatalogEntry => ({ id: `file.export.${fmt.toLowerCase() as Lowercase<typeof fmt>}`, label: `Export as ${fmt}`, group: 'File', where: EVERYWHERE, keywords: ['save', 'download', fmt.toLowerCase()], available: needsParts }),
  ),
  { id: 'file.delete-all-parts', label: 'Delete all parts…', group: 'File', where: SCENE, keywords: ['clear', 'empty', 'reset'], available: needsParts },
  { id: 'file.demos', label: 'Open the demo gallery', group: 'File', where: EVERYWHERE, keywords: ['examples', 'samples', 'demo'] },

  { id: 'edit.undo', label: 'Undo', group: 'Edit', where: HISTORY, shortcuts: ['Ctrl+Z'] },
  { id: 'edit.redo', label: 'Redo', group: 'Edit', where: HISTORY, shortcuts: ['Ctrl+Shift+Z', 'Ctrl+Y'] },
  { id: 'edit.delete', label: 'Delete selected parts', group: 'Edit', where: SCENE, shortcuts: ['Del', 'Backspace'], keywords: ['remove'], available: needsSelection },
  { id: 'edit.select-all', label: 'Select all parts', group: 'Edit', where: SCENE, shortcuts: ['Ctrl+A'], available: needsParts },
  { id: 'edit.deselect', label: 'Deselect all', group: 'Edit', where: SCENE, shortcuts: ['Esc'], keywords: ['clear selection', 'escape'] },

  ...VIEWS.map(([v, name]): CatalogEntry => ({ id: `view.${v}`, label: `View: ${name}`, group: 'View', where: SCENE, shortcuts: viewShortcuts(v), keywords: ['camera', 'orient', v] })),
  { id: 'view.focus', label: 'Frame the selection', group: 'View', where: SCENE, shortcuts: ['F'], keywords: ['zoom', 'focus', 'fit selection'], available: needsSelection },
  { id: 'view.grid', label: 'Show or hide the grid', group: 'View', where: SCENE, keywords: ['grid', 'toggle'] },

  ...PICKS.map(
    ([, label, key]): CatalogEntry => ({ id: `pick.${label.toLowerCase() as Lowercase<typeof label>}`, label: `Pick: ${label}`, group: 'Selection', where: SCENE, shortcuts: [key], keywords: ['select', 'pick', label.toLowerCase()] }),
  ),

  { id: 'tool.select', label: 'Select', group: 'Tools', where: SCENE, shortcuts: ['V'] },
  { id: 'tool.move', label: 'Move', group: 'Tools', where: SCENE, shortcuts: ['G'], keywords: ['translate'] },
  { id: 'tool.rotate', label: 'Rotate', group: 'Tools', where: SCENE, shortcuts: ['R'] },
  { id: 'tool.transform-space', label: 'Move and rotate in world or local axes', group: 'Tools', where: SCENE, shortcuts: ['X'], keywords: ['world', 'local', 'space'] },
  { id: 'sketch.new', label: 'New sketch', group: 'Sketch', where: ['part'], shortcuts: ['K'], keywords: ['draw', 'profile'] },

  { id: 'help.getting-started', label: 'Getting started', group: 'Help', where: EVERYWHERE, keywords: ['help', 'guide', 'tour', 'how'] },
  { id: 'theme.toggle', label: 'Switch light or dark theme', group: 'Appearance', where: EVERYWHERE, keywords: ['dark', 'light', 'theme', 'colors'] },
]

/** A command's entry by id. */
export function catalogEntry(id: CommandId): CatalogEntry | undefined {
  return CATALOG.find((c) => c.id === id)
}

/** The shortcut a menu prints beside a command (its first), if any. */
export function shortcutOf(id: CommandId): string | undefined {
  return catalogEntry(id)?.shortcuts?.[0]
}
