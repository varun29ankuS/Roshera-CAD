/**
 * Every command's icon (U1; Varun 2026-12-12: "build icons whereever
 * needed"). Keyed by every `CommandId`, so a command without an icon does not
 * compile. `tool` names a rendered tool icon (a small part, or for a sketch
 * tool an upright sketch panel, in isometric) and `ui` an interface glyph,
 * both from our rendered set (`scripts/icons`); `sketch` names one of the
 * sketch bench's line icons (`components/sketch/sketch-icons`), kept for the
 * constraint marks, which the sketch also draws on its own geometry.
 * Dependency free (types only), so the tests read it.
 */

import type { ToolIconName, UiIconName } from '../../components/ui/icon-manifest.ts'
import type * as SketchIcons from '../../components/sketch/sketch-icons.tsx'
import { SKETCH_CONSTRAINTS, SKETCH_DRAW, SKETCH_MODIFY, type CommandId, type SketchConstraint } from './catalog.ts'

export type SketchIconName = keyof typeof SketchIcons

export type IconRef = { tool: ToolIconName } | { ui: UiIconName } | { sketch: SketchIconName }

const t = (tool: ToolIconName): IconRef => ({ tool })
const u = (ui: UiIconName): IconRef => ({ ui })
const k = (sketch: SketchIconName): IconRef => ({ sketch })

// Sketch tools draw with the rendered set (scripts/icons/scenes_sketch.py,
// 2026-12-13): an upright sketch panel, the curve the tool makes in yellow.
const DRAW_ICON: Record<(typeof SKETCH_DRAW)[number][0], IconRef> = {
  line: t('line'),
  centerline: t('sketch-centerline'),
  rectangle: t('rectangle'),
  'center-rectangle': t('sketch-center-rectangle'),
  circle: t('circle'),
  arc3: t('sketch-arc-3pt'),
  'arc-center': t('sketch-arc-center'),
  polygon: t('sketch-polygon'),
  slot: t('sketch-slot'),
  spline: t('sketch-spline'),
  point: t('point'),
}
const MODIFY_ICON: Record<(typeof SKETCH_MODIFY)[number][0], IconRef> = {
  trim: t('sketch-trim'),
  extend: t('sketch-extend'),
  fillet: t('sketch-fillet'),
  chamfer: t('sketch-chamfer'),
  mirror: t('sketch-mirror'),
  'circular-pattern': t('sketch-circular-pattern'),
}
const CONSTRAINT_ICON: Record<SketchConstraint, SketchIconName> = {
  Horizontal: 'HorizontalIcon',
  Vertical: 'VerticalIcon',
  Coincident: 'CoincidentIcon',
  PointOnCurve: 'OnCurveIcon',
  Midpoint: 'MidpointIcon',
  Parallel: 'ParallelIcon',
  Perpendicular: 'PerpendicularIcon',
  Equal: 'EqualIcon',
  Tangent: 'TangentIcon',
  Concentric: 'ConcentricIcon',
  Symmetric: 'SymmetricIcon',
}

export const COMMAND_ICONS: Record<CommandId, IconRef> = {
  'palette.open': u('search'),
  'workspace.part': t('box'),
  'workspace.assembly': t('assembly'),
  'workspace.drawing': u('drawing'),
  'workspace.dfm': u('dfm'),
  'workspace.simulate': t('simulate'),

  'file.new': u('file'),
  'file.import-step': u('file-up'),
  'file.export.step': u('file-down'),
  'file.export.stl': u('file-down'),
  'file.export.obj': u('file-down'),
  'file.export.ros': u('file-down'),
  'file.delete-all-parts': u('trash'),
  'file.demos': u('box-3d'),

  'edit.undo': u('undo'),
  'edit.redo': u('redo'),
  'edit.delete': u('trash'),
  'edit.select-all': u('select-all'),
  'edit.deselect': u('deselect'),

  'view.front': t('view-front'),
  'view.back': t('view-back'),
  'view.left': t('view-left'),
  'view.right': t('view-right'),
  'view.top': t('view-top'),
  'view.bottom': t('view-bottom'),
  'view.isometric': t('view-iso'),
  'view.focus': t('view-focus'),
  'view.grid': u('grid'),

  'pick.part': t('select-object'),
  'pick.face': t('select-face'),
  'pick.edge': t('select-edge'),
  'pick.vertex': t('select-vertex'),

  'tool.select': u('mouse-pointer'),
  'tool.move': t('translate'),
  'tool.rotate': t('rotate'),
  'tool.transform-space': t('axes'),
  'tool.apply': u('check'),
  'sketch.new': t('sketch'),

  'model.extrude': t('extrude'),
  'model.press-pull': t('offset'),
  'create.box': t('box'),
  'create.cylinder': t('cylinder'),
  'create.sphere': t('sphere'),
  'create.cone': t('cone'),
  'create.torus': t('torus'),
  'model.fillet': t('fillet'),
  'model.fillet-variable': t('fillet'),
  'model.fillet-linear': t('fillet'),
  'model.fillet-stations': t('fillet'),
  'model.chamfer': t('chamfer'),
  'model.shell': t('shell'),
  'boolean.union': t('union'),
  'boolean.subtract': t('subtract'),
  'boolean.intersect': t('intersect'),
  'pattern.circular': t('circular-pattern'),
  'pattern.linear': t('linear-pattern'),
  'pattern.mirror': t('mirror'),

  'inspect.measure': t('measure'),
  'inspect.section': t('section'),
  'inspect.dimensions': t('dimensions'),
  'inspect.distance': t('distance'),
  'inspect.mass': t('mass-properties'),
  'inspect.interference': t('interference'),

  'help.getting-started': u('help'),
  'theme.toggle': u('moon'),

  ...(Object.fromEntries(SKETCH_DRAW.map(([tool]) => [`sketch.draw.${tool}`, DRAW_ICON[tool]])) as Record<`sketch.draw.${(typeof SKETCH_DRAW)[number][0]}`, IconRef>),
  ...(Object.fromEntries(SKETCH_MODIFY.map(([tool]) => [`sketch.modify.${tool}`, MODIFY_ICON[tool]])) as Record<`sketch.modify.${(typeof SKETCH_MODIFY)[number][0]}`, IconRef>),
  ...(Object.fromEntries(SKETCH_CONSTRAINTS.map(([kind]) => [`sketch.constrain.${kind.toLowerCase()}`, k(CONSTRAINT_ICON[kind])])) as Record<`sketch.constrain.${Lowercase<SketchConstraint>}`, IconRef>),
  'sketch.fix': k('FixIcon'),
  'sketch.dimension': k('DimensionIcon'),
  'sketch.offset': t('sketch-offset'),
  'sketch.linear-pattern': t('sketch-linear-pattern'),
  'sketch.select': k('SelectIcon'),
  'sketch.delete': k('DeleteIcon'),
  'sketch.construction': k('ConstructionIcon'),
  'sketch.undo': k('UndoIcon'),
  'sketch.end-chain': k('LineIcon'),
  'sketch.escape': u('x'),
  'sketch.finish': u('check'),
  'sketch.cancel': u('x'),
}
