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
  /** Faces picked (Face pick mode). */
  facesPicked: number
  /** A modelling tool's panel is open (lib/tools). */
  toolOpen: boolean
  /** The sketch bench, while it is open. */
  bench: BenchState | null
}

/** What the sketch bench's commands read. */
export interface BenchState {
  /** Sketch entities selected. */
  selected: number
  /** The constraints the selection takes (`lib/sketch-bench` constraintsFor). */
  offers: readonly SketchConstraint[]
  /** Exactly one point is selected (Fix pins it). */
  onePoint: boolean
  /** A drawn constraint is selected (Delete removes it). */
  constraintSelected: boolean
  /** Steps the bench can undo. */
  undoable: number
  /** The sketch has no geometry yet. */
  empty: boolean
  /** A change is on its way to the kernel. */
  busy: boolean
}

/** Everywhere: every workspace and the sketch. */
export const EVERYWHERE: readonly Context[] = ['part', 'assembly', 'drawing', 'dfm', 'simulate', 'sketch', 'sketch-panel']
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

/** The sketch bench's drawing tools: [id, label, key]. The id is the bench's
 *  tool (`lib/sketch-bench` BenchTool). */
export const SKETCH_DRAW = [
  ['line', 'Line', 'L'],
  ['centerline', 'Centre line', null],
  ['rectangle', 'Rectangle', 'R'],
  ['center-rectangle', 'Centre rectangle', null],
  ['circle', 'Circle', 'C'],
  ['arc3', '3-point arc', 'A'],
  ['arc-center', 'Centre arc', null],
  ['polygon', 'Polygon', 'P'],
  ['slot', 'Slot', null],
  ['spline', 'Spline', 'S'],
  ['point', 'Point', null],
] as const

/** The bench's modify tools that work by clicking: [id, label, key]. */
export const SKETCH_MODIFY = [
  ['trim', 'Trim', 'T'],
  ['extend', 'Extend', null],
  ['fillet', 'Sketch fillet', 'F'],
  ['chamfer', 'Sketch chamfer', null],
  ['mirror', 'Sketch mirror', 'M'],
  ['circular-pattern', 'Sketch circular pattern', null],
] as const

/** The geometric constraints the bench applies to a selection: [kind, label,
 *  what it needs]. */
export const SKETCH_CONSTRAINTS = [
  ['Horizontal', 'Horizontal', 'a line'],
  ['Vertical', 'Vertical', 'a line'],
  ['Coincident', 'Coincident', 'two points'],
  ['PointOnCurve', 'Point on curve', 'a point and a line or curve'],
  ['Midpoint', 'Midpoint', 'a point and a line'],
  ['Parallel', 'Parallel', 'two lines'],
  ['Perpendicular', 'Perpendicular', 'two lines'],
  ['Equal', 'Equal', 'two lines, or two circles or arcs'],
  ['Tangent', 'Tangent', 'a line and a circle or arc, or two of them'],
  ['Concentric', 'Concentric', 'two circles or arcs'],
  ['Symmetric', 'Symmetric', 'two points and a line'],
] as const

export type SketchConstraint = (typeof SKETCH_CONSTRAINTS)[number][0]

/** The primitives Create makes, with the size it makes them (mm). */
export const PRIMITIVES = [
  ['box', 'Box'],
  ['cylinder', 'Cylinder'],
  ['sphere', 'Sphere'],
  ['cone', 'Cone'],
  ['torus', 'Torus'],
] as const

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
  | 'tool.apply'
  | 'sketch.new'
  | 'model.extrude'
  | 'model.press-pull'
  | 'model.fillet'
  | 'model.fillet-variable'
  | 'model.fillet-linear'
  | 'model.fillet-stations'
  | 'model.chamfer'
  | 'model.shell'
  | 'boolean.union'
  | 'boolean.subtract'
  | 'boolean.intersect'
  | 'pattern.circular'
  | 'pattern.linear'
  | 'pattern.mirror'
  | `create.${(typeof PRIMITIVES)[number][0]}`
  | 'inspect.measure'
  | 'inspect.section'
  | 'inspect.dimensions'
  | 'inspect.distance'
  | 'inspect.mass'
  | 'inspect.interference'
  | 'help.getting-started'
  | 'theme.toggle'
  | `sketch.draw.${(typeof SKETCH_DRAW)[number][0]}`
  | `sketch.modify.${(typeof SKETCH_MODIFY)[number][0]}`
  | `sketch.constrain.${Lowercase<SketchConstraint>}`
  | 'sketch.fix'
  | 'sketch.dimension'
  | 'sketch.offset'
  | 'sketch.linear-pattern'
  | 'sketch.select'
  | 'sketch.delete'
  | 'sketch.construction'
  | 'sketch.undo'
  | 'sketch.end-chain'
  | 'sketch.escape'
  | 'sketch.finish'
  | 'sketch.cancel'

export interface CatalogEntry extends CommandDef<AppState> {
  id: CommandId
}

const needsSelection = (s: AppState) => (s.selectedParts === 0 ? 'Select a part first' : null)
const needsParts = (s: AppState) => (s.parts === 0 ? 'This document has no parts yet' : null)
const onePart = (s: AppState) => (s.selectedParts !== 1 ? 'Select one part' : null)
const twoParts = (s: AppState) => (s.selectedParts !== 2 ? 'Select two parts (Shift-click the second)' : null)
const twoOrMoreParts = (s: AppState) => (s.selectedParts < 2 ? 'Select two or more parts (Shift-click)' : null)
const twoFaces = (s: AppState) => (s.facesPicked !== 2 ? 'Pick two faces (Face pick mode, 2; Shift-click the second)' : null)
const PART: readonly Context[] = ['part']
const SKETCH: readonly Context[] = ['sketch']
const benchSelection = (what: string) => (s: AppState) => (!s.bench || s.bench.selected === 0 ? `Select ${what} first` : null)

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
  { id: 'edit.deselect', label: 'Deselect all', group: 'Edit', where: SCENE, shortcuts: ['Esc'], keywords: ['clear selection', 'escape', 'cancel tool'] },

  ...VIEWS.map(([v, name]): CatalogEntry => ({ id: `view.${v}`, label: `View: ${name}`, group: 'View', where: SCENE, shortcuts: viewShortcuts(v), keywords: ['camera', 'orient', v] })),
  { id: 'view.focus', label: 'Frame the selection', group: 'View', where: SCENE, shortcuts: ['F'], keywords: ['zoom', 'focus', 'fit selection'], available: needsSelection },
  { id: 'view.grid', label: 'Show or hide the grid', group: 'View', where: SCENE, keywords: ['grid', 'toggle'] },

  ...PICKS.map(
    ([, label, key]): CatalogEntry => ({ id: `pick.${label.toLowerCase() as Lowercase<typeof label>}`, label: `Pick: ${label}`, group: 'Selection', where: SCENE, shortcuts: [key], keywords: ['select', 'pick', label.toLowerCase()] }),
  ),

  { id: 'tool.select', label: 'Select', group: 'Tools', where: SCENE, shortcuts: ['V'] },
  { id: 'tool.move', label: 'Move', group: 'Tools', where: SCENE, shortcuts: ['G'], keywords: ['translate'] },
  { id: 'tool.rotate', label: 'Rotate', group: 'Tools', where: SCENE, shortcuts: ['R'] },
  // Enter applies the open tool from anywhere -- a field, the box on the
  // model, or the model after picking more edges -- as SolidCraft's does.
  { id: 'tool.apply', label: 'Apply the open tool', group: 'Tools', where: SCENE, shortcuts: ['Enter'], keywords: ['ok', 'done', 'apply'], quiet: true, available: (s) => (s.toolOpen ? null : 'No tool is open') },
  { id: 'tool.transform-space', label: 'Move and rotate in world or local axes', group: 'Tools', where: SCENE, shortcuts: ['X'], keywords: ['world', 'local', 'space'] },
  { id: 'sketch.new', label: 'New sketch', group: 'Sketch', where: ['part'], shortcuts: ['K'], keywords: ['draw', 'profile'] },

  // Extrude takes a finished sketch's outline; Press pull pushes or pulls a
  // face of the part -- two tools, as SolidCraft has them.
  { id: 'model.extrude', label: 'Extrude', group: 'Create', where: PART, keywords: ['sketch', 'profile', 'boss', 'cut', 'pad'] },
  { id: 'model.press-pull', label: 'Press pull', group: 'Modify', where: PART, shortcuts: ['Q'], keywords: ['push', 'pull', 'face', 'offset face'] },
  ...PRIMITIVES.map(([kind, name]): CatalogEntry => ({ id: `create.${kind}`, label: name, group: 'Create', where: PART, keywords: ['primitive', 'create', kind] })),

  // Fillet, chamfer and shell open their tool panel, which asks for the
  // edges (or the part) itself and applies only when they are picked.
  { id: 'model.fillet', label: 'Fillet', group: 'Modify', where: PART, keywords: ['round', 'blend', 'edge'] },
  { id: 'model.fillet-variable', label: 'Fillet with a radius per edge', group: 'Modify', where: PART, keywords: ['fillet', 'variable'] },
  { id: 'model.fillet-linear', label: 'Fillet from one radius to another', group: 'Modify', where: PART, keywords: ['fillet', 'variable', 'taper'] },
  { id: 'model.fillet-stations', label: 'Fillet with radii along the edge', group: 'Modify', where: PART, keywords: ['fillet', 'variable', 'stations'] },
  { id: 'model.chamfer', label: 'Chamfer', group: 'Modify', where: PART, keywords: ['bevel', 'edge'] },
  { id: 'model.shell', label: 'Shell', group: 'Modify', where: PART, keywords: ['hollow', 'wall', 'thickness'] },
  { id: 'boolean.union', label: 'Union', group: 'Modify', where: PART, keywords: ['boolean', 'join', 'combine', 'add'], available: twoParts },
  { id: 'boolean.subtract', label: 'Subtract', group: 'Modify', where: PART, keywords: ['boolean', 'cut', 'difference'], available: twoParts },
  { id: 'boolean.intersect', label: 'Intersect', group: 'Modify', where: PART, keywords: ['boolean', 'common'], available: twoParts },

  // Patterns and Mirror open their tool panel, which asks for the part if
  // none is picked: command-then-select works as select-then-command does.
  { id: 'pattern.circular', label: 'Circular pattern', group: 'Arrange', where: PART, keywords: ['pattern', 'polar', 'array'] },
  { id: 'pattern.linear', label: 'Linear pattern', group: 'Arrange', where: PART, keywords: ['pattern', 'array', 'rectangular'] },
  { id: 'pattern.mirror', label: 'Mirror', group: 'Arrange', where: PART, keywords: ['symmetry', 'reflect'] },

  { id: 'inspect.measure', label: 'Measure between two faces', group: 'Inspect', where: PART, shortcuts: ['M'], keywords: ['distance', 'angle', 'gap'], available: twoFaces },
  { id: 'inspect.section', label: 'Section view', group: 'Inspect', where: PART, keywords: ['cut', 'clip', 'cross section'] },
  { id: 'inspect.dimensions', label: 'Show or hide the part\'s dimensions', group: 'Inspect', where: PART, keywords: ['dimensions', 'sizes'], available: onePart },
  { id: 'inspect.distance', label: 'Distance between two parts', group: 'Inspect', where: PART, keywords: ['measure', 'gap', 'bounds'], available: twoParts },
  { id: 'inspect.mass', label: 'Mass properties', group: 'Inspect', where: PART, keywords: ['volume', 'mass', 'centre of mass', 'inertia'], available: onePart },
  { id: 'inspect.interference', label: 'Interference', group: 'Inspect', where: PART, keywords: ['clash', 'overlap', 'collision'], available: twoOrMoreParts },

  { id: 'help.getting-started', label: 'Getting started', group: 'Help', where: EVERYWHERE, keywords: ['help', 'guide', 'tour', 'how'] },
  { id: 'theme.toggle', label: 'Switch light or dark theme', group: 'Appearance', where: EVERYWHERE, keywords: ['dark', 'light', 'theme', 'colors'] },

  // The sketch bench (its tools were a rail of their own with their own keys,
  // until 2026-12-12). They apply only while a sketch is open on the bench.
  ...SKETCH_DRAW.map(([tool, label, key]): CatalogEntry => ({ id: `sketch.draw.${tool}`, label, group: 'Sketch: draw', where: SKETCH, shortcuts: key ? [key] : undefined, keywords: ['draw', 'sketch', tool] })),
  { id: 'sketch.dimension', label: 'Smart dimension', group: 'Sketch: constrain', where: SKETCH, shortcuts: ['D'], keywords: ['dimension', 'size', 'distance', 'radius', 'angle'] },
  ...SKETCH_MODIFY.map(([tool, label, key]): CatalogEntry => ({ id: `sketch.modify.${tool}`, label, group: 'Sketch: modify', where: SKETCH, shortcuts: key ? [key] : undefined, keywords: ['sketch', tool] })),
  { id: 'sketch.offset', label: 'Sketch offset', group: 'Sketch: modify', where: SKETCH, keywords: ['offset', 'parallel copy'], available: benchSelection('a closed loop') },
  { id: 'sketch.linear-pattern', label: 'Sketch linear pattern', group: 'Sketch: modify', where: SKETCH, keywords: ['pattern', 'array'], available: benchSelection('what to pattern') },
  ...SKETCH_CONSTRAINTS.map(
    ([kind, label, needs]): CatalogEntry => ({
      id: `sketch.constrain.${kind.toLowerCase() as Lowercase<SketchConstraint>}`,
      label,
      group: 'Sketch: constrain',
      where: SKETCH,
      keywords: ['constraint', 'relation', kind.toLowerCase()],
      available: (s) => (s.bench?.offers.includes(kind) ? null : `Select ${needs}`),
    }),
  ),
  { id: 'sketch.fix', label: 'Fix', group: 'Sketch: constrain', where: SKETCH, keywords: ['pin', 'lock', 'ground'], available: (s) => (s.bench?.onePoint ? null : 'Select a point') },
  { id: 'sketch.select', label: 'Select', group: 'Sketch: edit', where: SKETCH, shortcuts: ['V'] },
  {
    id: 'sketch.delete',
    label: 'Delete from the sketch',
    group: 'Sketch: edit',
    where: SKETCH,
    shortcuts: ['Del', 'Backspace'],
    keywords: ['remove', 'erase'],
    available: (s) => (s.bench && (s.bench.selected > 0 || s.bench.constraintSelected) ? null : 'Select geometry or a constraint first'),
  },
  { id: 'sketch.construction', label: 'Construction geometry', group: 'Sketch: edit', where: SKETCH, shortcuts: ['X'], keywords: ['reference', 'helper', 'dashed'], available: benchSelection('the geometry') },
  { id: 'sketch.undo', label: 'Undo in the sketch', group: 'Sketch: edit', where: SKETCH, shortcuts: ['Ctrl+Z'], available: (s) => (s.bench && s.bench.undoable > 0 ? null : 'Nothing to undo in this sketch') },
  { id: 'sketch.end-chain', label: 'End the line chain', group: 'Sketch: edit', where: SKETCH, shortcuts: ['Enter'] },
  { id: 'sketch.escape', label: 'Step back (tool, then selection)', group: 'Sketch: edit', where: SKETCH, shortcuts: ['Esc'] },
  {
    id: 'sketch.finish',
    label: 'Finish sketch',
    group: 'Sketch',
    where: SKETCH,
    keywords: ['done', 'complete', 'extrude', 'exit'],
    available: (s) => (!s.bench ? 'No sketch is open' : s.bench.busy ? 'The sketch is still updating' : s.bench.empty ? 'Draw something first' : null),
  },
  { id: 'sketch.cancel', label: 'Cancel sketch', group: 'Sketch', where: SKETCH, keywords: ['discard', 'exit', 'close'] },
]

/** A command's entry by id. */
export function catalogEntry(id: CommandId): CatalogEntry | undefined {
  return CATALOG.find((c) => c.id === id)
}

/** The shortcut a menu prints beside a command (its first), if any. */
export function shortcutOf(id: CommandId): string | undefined {
  return catalogEntry(id)?.shortcuts?.[0]
}
