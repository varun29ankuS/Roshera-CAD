/**
 * The ribbon's layout (U1 slice 2b). Studied by operating SolidCraft 0.62 live
 * (2026-12-12, `.scratch-solidcraft/study.md`); Varun: "parity is essential",
 * "it has to feel uncluttered".
 *
 * A group shows its few most used tools as buttons; the ▾ under its label
 * opens the WHOLE group, in sections -- the buttons are a subset of the menu,
 * never the other way round. Everything about a tool (label, icon, key, why it
 * cannot run now) comes from the registry command, never from here.
 *
 * The tabs follow where you are: the Part workspace has Solid, Inspect and
 * View; an open sketch has its own Sketch tab, ending in Finish and Cancel.
 * Tabs and menus list only commands that exist -- a tool not built yet is in
 * the parity table, not a greyed row (a greyed row means "not now").
 *
 * Dependency free (`test/ribbon.test.mjs`).
 */

import type { Context } from './core.ts'
import { SKETCH_CONSTRAINTS, type CommandId, type SketchConstraint } from './catalog.ts'

/** One section of a group's menu: an optional heading and its commands. */
export interface MenuSection {
  title?: string
  ids: readonly CommandId[]
}

export interface RibbonGroup {
  label: string
  /** The buttons on the ribbon: a few, each also in `menu`. */
  shown: readonly CommandId[]
  /** Everything in the group, as its ▾ lists it. */
  menu: readonly MenuSection[]
}

export interface RibbonTab {
  id: string
  label: string
  /** A contextual tab (the sketch's) is drawn in its own colour. */
  contextual?: boolean
  groups: readonly RibbonGroup[]
}

const CONSTRAINTS: readonly CommandId[] = SKETCH_CONSTRAINTS.map(
  ([kind]) => `sketch.constrain.${kind.toLowerCase() as Lowercase<SketchConstraint>}` as const,
)

export const PART_TABS: readonly RibbonTab[] = [
  {
    id: 'solid',
    label: 'Solid',
    groups: [
      { label: 'Sketch', shown: ['sketch.new'], menu: [{ ids: ['sketch.new'] }] },
      {
        label: 'Create',
        shown: ['model.extrude', 'create.box'],
        menu: [
          { ids: ['model.extrude'] },
          { title: 'Primitives', ids: ['create.box', 'create.cylinder', 'create.sphere', 'create.cone', 'create.torus'] },
        ],
      },
      {
        label: 'Modify',
        shown: ['model.fillet', 'model.chamfer', 'model.shell', 'model.press-pull'],
        menu: [
          { title: 'Edges', ids: ['model.fillet', 'model.fillet-variable', 'model.fillet-linear', 'model.fillet-stations', 'model.chamfer'] },
          { title: 'Faces', ids: ['model.press-pull'] },
          { title: 'Bodies', ids: ['model.shell'] },
        ],
      },
      {
        label: 'Combine',
        shown: ['boolean.union', 'boolean.subtract'],
        menu: [{ ids: ['boolean.union', 'boolean.subtract', 'boolean.intersect'] }],
      },
      {
        label: 'Arrange',
        shown: ['tool.move', 'pattern.mirror', 'pattern.circular'],
        menu: [
          { title: 'Move', ids: ['tool.move', 'tool.rotate', 'tool.transform-space'] },
          { title: 'Copy', ids: ['pattern.mirror', 'pattern.circular', 'pattern.linear'] },
        ],
      },
    ],
  },
  {
    id: 'inspect',
    label: 'Inspect',
    groups: [
      {
        label: 'Measure',
        shown: ['inspect.measure', 'inspect.distance'],
        menu: [{ ids: ['inspect.measure', 'inspect.distance', 'inspect.dimensions'] }],
      },
      { label: 'Check', shown: ['inspect.mass', 'inspect.interference'], menu: [{ ids: ['inspect.mass', 'inspect.interference'] }] },
      { label: 'Section', shown: ['inspect.section'], menu: [{ ids: ['inspect.section'] }] },
    ],
  },
  {
    id: 'view',
    label: 'View',
    groups: [
      {
        label: 'Orient',
        shown: ['view.isometric', 'view.front', 'view.top', 'view.right'],
        menu: [{ ids: ['view.isometric', 'view.front', 'view.back', 'view.left', 'view.right', 'view.top', 'view.bottom'] }],
      },
      { label: 'Show', shown: ['view.focus', 'view.grid'], menu: [{ ids: ['view.focus', 'view.grid'] }] },
      {
        label: 'Pick',
        shown: ['pick.part', 'pick.face', 'pick.edge'],
        menu: [{ ids: ['tool.select'] }, { title: 'What a click picks', ids: ['pick.part', 'pick.face', 'pick.edge', 'pick.vertex'] }],
      },
    ],
  },
]

export const SKETCH_TAB: RibbonTab = {
  id: 'sketch',
  label: 'Sketch',
  contextual: true,
  groups: [
    {
      label: 'Draw',
      shown: ['sketch.draw.line', 'sketch.draw.rectangle', 'sketch.draw.circle', 'sketch.draw.arc3'],
      menu: [
        { title: 'Lines', ids: ['sketch.draw.line', 'sketch.draw.centerline', 'sketch.draw.spline'] },
        { title: 'Shapes', ids: ['sketch.draw.rectangle', 'sketch.draw.center-rectangle', 'sketch.draw.circle', 'sketch.draw.polygon', 'sketch.draw.slot'] },
        { title: 'Arcs', ids: ['sketch.draw.arc3', 'sketch.draw.arc-center'] },
        { title: 'Points', ids: ['sketch.draw.point'] },
      ],
    },
    {
      label: 'Constrain',
      shown: ['sketch.dimension'],
      menu: [{ ids: ['sketch.dimension'] }, { title: 'Relations', ids: [...CONSTRAINTS, 'sketch.fix'] }],
    },
    {
      label: 'Modify',
      shown: ['sketch.modify.trim', 'sketch.offset', 'sketch.modify.fillet'],
      menu: [
        { ids: ['sketch.modify.trim', 'sketch.modify.extend', 'sketch.offset'] },
        { title: 'Corners', ids: ['sketch.modify.fillet', 'sketch.modify.chamfer'] },
        { title: 'Copy', ids: ['sketch.modify.mirror', 'sketch.modify.circular-pattern', 'sketch.linear-pattern'] },
      ],
    },
    {
      label: 'Edit',
      shown: ['sketch.construction'],
      menu: [{ ids: ['sketch.select', 'sketch.construction', 'sketch.delete', 'sketch.undo'] }],
    },
    { label: 'Exit', shown: ['sketch.finish', 'sketch.cancel'], menu: [{ ids: ['sketch.finish', 'sketch.cancel'] }] },
  ],
}

/** The tabs where you are: the sketch's own while sketching (nothing else
 *  runs then), the Part workspace's otherwise. */
export function ribbonTabs(context: Context): readonly RibbonTab[] {
  return context === 'sketch' ? [SKETCH_TAB] : PART_TABS
}

/** Every command a group's menu lists, in order. */
export function groupCommands(group: RibbonGroup): CommandId[] {
  return group.menu.flatMap((s) => [...s.ids])
}

/** A shorter name where the command's own label is too long for a ribbon
 *  button (its tooltip and the menus keep the full one). */
export const RIBBON_LABEL: Partial<Record<CommandId, string>> = {
  'sketch.new': 'New sketch',
  'pattern.circular': 'Pattern',
  'inspect.measure': 'Measure',
  'inspect.section': 'Section',
  'inspect.mass': 'Mass',
  'inspect.distance': 'Distance',
  'inspect.interference': 'Interference',
  'view.isometric': 'Iso',
  'view.front': 'Front',
  'view.top': 'Top',
  'view.right': 'Right',
  'view.focus': 'Frame',
  'view.grid': 'Grid',
  'pick.part': 'Part',
  'pick.face': 'Face',
  'pick.edge': 'Edge',
  'sketch.draw.arc3': 'Arc',
  'sketch.dimension': 'Dimension',
  'sketch.offset': 'Offset',
  'sketch.modify.fillet': 'Fillet',
  'sketch.construction': 'Construction',
  'sketch.finish': 'Finish',
  'sketch.cancel': 'Cancel',
}
