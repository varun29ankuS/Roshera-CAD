/**
 * Every command's icon (U1; Varun 2026-12-12: "build icons whereever
 * needed"). Keyed by every `CommandId`, so a command without an icon does not
 * compile. `tool` names a rendered tool icon (a small part, or for a sketch
 * tool an upright sketch panel, in isometric) and `ui` an interface glyph,
 * both from our rendered set (`scripts/icons`); `sketch` names one of the
 * sketch bench's line icons (`components/sketch/sketch-icons`); `flat` and
 * `solid` the drawn sets the ribbon's sketch and part tools use
 * (`lib/sketch-glyphs`, `lib/model-glyphs`); `glyph` the tools added to make
 * the ribbon whole, drawn in the same two languages (`lib/tool-glyphs`).
 * Dependency free (types only), so the tests read it.
 */

import type { ToolIconName, UiIconName } from '../../components/ui/icon-manifest.ts'
import type * as SketchIcons from '../../components/sketch/sketch-icons.tsx'
import type { SketchGlyphName } from '../sketch-glyphs.ts'
import type { ModelGlyphName } from '../model-glyphs.ts'
import type { ToolGlyphName } from '../tool-glyphs.ts'
import {
  ASM_MATES,
  DFM_CHECKS,
  DFM_CHECK_TOOLS,
  DFM_PROCESS_TOOLS,
  DRAWING_DIMENSION_EDITS,
  DRAWING_DIMENSIONS,
  DRAWING_EXPORTS,
  DRAWING_MEASURES,
  DRAWING_VIEWS,
  ELSEWHERE,
  NOT_BUILT,
  SKETCH_CONSTRAINTS,
  SKETCH_DRAW,
  SKETCH_MODIFY,
  SIM_LOADS,
  SIM_RESULTS,
  SIM_SUPPORTS,
  type AssemblyToolId,
  type CommandId,
  type DfmToolId,
  type DrawingToolId,
  type SimToolId,
  type SketchConstraint,
} from './catalog.ts'

export type SketchIconName = keyof typeof SketchIcons

/** `flat`: a sketch tool's flat glyph (`lib/sketch-glyphs`); `solid`: a part
 *  tool's small solid (`lib/model-glyphs`) -- Varun 2026-12-14: "circle
 *  should look like circle ... look at the icons on solidcraft", "what about
 *  3d icons? for modelling the solid", "put the icons in". */
export type IconRef = { tool: ToolIconName } | { ui: UiIconName } | { sketch: SketchIconName } | { flat: SketchGlyphName } | { solid: ModelGlyphName } | { glyph: ToolGlyphName }

const t = (tool: ToolIconName): IconRef => ({ tool })
const u = (ui: UiIconName): IconRef => ({ ui })
const k = (sketch: SketchIconName): IconRef => ({ sketch })
const fl = (flat: SketchGlyphName): IconRef => ({ flat })
const so = (solid: ModelGlyphName): IconRef => ({ solid })

/** The tools added to make the ribbon whole each draw the glyph named by
 *  their id: an id with no glyph in `lib/tool-glyphs` does not compile. */
type GlyphId =
  | (typeof NOT_BUILT)[number][0]
  | (typeof ELSEWHERE)[number][0]
  | (typeof DFM_CHECKS)[number][0]
  | 'view.fit'
  | 'view.visual-style'
  | 'inspect.check-contact'
  | `drawing.view.${(typeof DRAWING_VIEWS)[number][0]}`
  | DrawingToolId
  | AssemblyToolId
  | SimToolId
  | DfmToolId
const GLYPH_IDS: readonly (GlyphId & ToolGlyphName)[] = [
  ...NOT_BUILT.map(([id]) => id),
  ...ELSEWHERE.map(([id]) => id),
  ...DFM_CHECKS.map(([id]) => id),
  'view.fit',
  'view.visual-style',
  'inspect.check-contact',
  // The Drawing workspace's tools, drawn as a sheet with the annotation in
  // amber (`lib/drawing-glyphs`).
  ...DRAWING_VIEWS.map(([kind]) => `drawing.view.${kind}` as const),
  'drawing.view.isometric',
  'drawing.view.hidden-lines',
  'drawing.view.delete',
  'drawing.sheet.size',
  'drawing.sheet.first-angle',
  'drawing.sheet.third-angle',
  'drawing.sheet.title-block',
  ...DRAWING_MEASURES.map(([id]) => id),
  ...DRAWING_DIMENSIONS.map(([id]) => id),
  ...DRAWING_DIMENSION_EDITS.map(([id]) => id),
  'drawing.check',
  'drawing.revision',
  ...DRAWING_EXPORTS.map(([fmt]) => `drawing.export.${fmt}` as const),
  // The Assembly, Simulate and DFM workspaces' tools (`lib/workspace-glyphs`):
  // two parts and the joint between them; the part held, loaded and
  // coloured by its result; the part with the problem area marked.
  'asm.new',
  'asm.add-part',
  'asm.remove-part',
  'asm.move',
  'asm.rotate',
  ...ASM_MATES.map(([id]) => id),
  'asm.solve',
  'asm.drive',
  'asm.clearance',
  'sim.study.static',
  'sim.part',
  ...SIM_SUPPORTS.map(([id]) => id),
  ...SIM_LOADS.map(([id]) => id),
  'sim.material',
  'sim.mesh.settings',
  'sim.mesh.make',
  'sim.mesh.local',
  'sim.mesh.refine',
  'sim.goal',
  'sim.run',
  ...SIM_RESULTS.map(([id]) => id),
  'sim.result.deformed',
  'sim.change-setup',
  ...DFM_PROCESS_TOOLS.map(([id]) => id),
  'dfm.run',
  ...DFM_CHECK_TOOLS.map(([id]) => id),
  'dfm.why',
  'dfm.show-all',
]
const GLYPH_ICON = Object.fromEntries(GLYPH_IDS.map((id): [GlyphId, IconRef] => [id, { glyph: id }])) as Record<GlyphId, IconRef>

// The sketch tools draw with flat glyphs: the shape itself, big and bold.
const DRAW_ICON: Record<(typeof SKETCH_DRAW)[number][0], IconRef> = {
  line: fl('line'),
  centerline: fl('centre-line'),
  rectangle: fl('rectangle'),
  'center-rectangle': fl('centre-rectangle'),
  circle: fl('circle'),
  arc3: fl('arc'),
  'arc-center': fl('centre-arc'),
  polygon: fl('polygon'),
  slot: fl('slot'),
  spline: fl('spline'),
  point: fl('point'),
}
const MODIFY_ICON: Record<(typeof SKETCH_MODIFY)[number][0], IconRef> = {
  trim: fl('trim'),
  extend: fl('extend'),
  fillet: fl('fillet'),
  chamfer: fl('chamfer'),
  mirror: fl('mirror'),
  'circular-pattern': fl('circular-pattern'),
}
const CONSTRAINT_ICON: Record<SketchConstraint, SketchGlyphName> = {
  Horizontal: 'horizontal',
  Vertical: 'vertical',
  Coincident: 'coincident',
  PointOnCurve: 'point-on-curve',
  Midpoint: 'midpoint',
  Parallel: 'parallel',
  Perpendicular: 'perpendicular',
  Equal: 'equal',
  Tangent: 'tangent',
  Concentric: 'concentric',
  Symmetric: 'symmetric',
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

  'view.front': so('view.front'),
  'view.back': t('view-back'),
  'view.left': t('view-left'),
  'view.right': so('view.right'),
  'view.top': so('view.top'),
  'view.bottom': t('view-bottom'),
  'view.isometric': so('view.isometric'),
  'view.focus': so('view.focus'),
  'view.grid': so('view.grid'),

  'pick.part': so('pick.part'),
  'pick.face': so('pick.face'),
  'pick.edge': so('pick.edge'),
  'pick.vertex': so('pick.vertex'),

  'tool.select': u('mouse-pointer'),
  'tool.move': so('tool.move'),
  'tool.rotate': so('tool.rotate'),
  'tool.transform-space': so('tool.transform-space'),
  'tool.apply': u('check'),
  'sketch.new': so('sketch.new'),

  'model.extrude': so('model.extrude'),
  'model.press-pull': so('model.press-pull'),
  'create.box': so('create.box'),
  'create.cylinder': so('create.cylinder'),
  'create.sphere': so('create.sphere'),
  'create.cone': so('create.cone'),
  'create.torus': so('create.torus'),
  'model.fillet': so('model.fillet'),
  'model.fillet-variable': so('model.fillet-variable'),
  'model.fillet-linear': so('model.fillet-linear'),
  'model.fillet-stations': so('model.fillet-stations'),
  'model.chamfer': so('model.chamfer'),
  'model.shell': so('model.shell'),
  'boolean.union': so('boolean.union'),
  'boolean.subtract': so('boolean.subtract'),
  'boolean.intersect': so('boolean.intersect'),
  'pattern.circular': so('pattern.circular'),
  'pattern.linear': so('pattern.linear'),
  'pattern.mirror': so('pattern.mirror'),

  'inspect.measure': so('inspect.measure'),
  'inspect.section': so('inspect.section'),
  'inspect.dimensions': so('inspect.dimensions'),
  'inspect.distance': so('inspect.distance'),
  'inspect.mass': so('inspect.mass'),
  'inspect.interference': so('inspect.interference'),

  'help.getting-started': u('help'),
  'theme.toggle': u('moon'),
  'account.password': u('lock'),
  'account.agent-keys': u('bot'),
  'account.sign-out': u('user'),

  ...(Object.fromEntries(SKETCH_DRAW.map(([tool]) => [`sketch.draw.${tool}`, DRAW_ICON[tool]])) as Record<`sketch.draw.${(typeof SKETCH_DRAW)[number][0]}`, IconRef>),
  ...(Object.fromEntries(SKETCH_MODIFY.map(([tool]) => [`sketch.modify.${tool}`, MODIFY_ICON[tool]])) as Record<`sketch.modify.${(typeof SKETCH_MODIFY)[number][0]}`, IconRef>),
  ...(Object.fromEntries(SKETCH_CONSTRAINTS.map(([kind]) => [`sketch.constrain.${kind.toLowerCase()}`, fl(CONSTRAINT_ICON[kind])])) as Record<`sketch.constrain.${Lowercase<SketchConstraint>}`, IconRef>),
  'sketch.fix': fl('fix'),
  'sketch.dimension': fl('dimension'),
  'sketch.offset': fl('offset'),
  'sketch.linear-pattern': fl('linear-pattern'),
  'sketch.select': fl('select'),
  'sketch.delete': fl('delete'),
  'sketch.construction': fl('construction'),
  'sketch.undo': k('UndoIcon'),
  'sketch.end-chain': fl('line'),
  'sketch.escape': u('x'),
  'sketch.finish': u('check'),
  'sketch.cancel': u('x'),

  ...GLYPH_ICON,
}
