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
import { MATE_TOOLS, couplingRefusal, type MateToolId, type PlacedRole } from '../assembly-tools.ts'
import { DFM_CHECK_LIST, checkRefusal, type DfmCheck } from '../dfm-checks.ts'
import type { DfmReport } from '../dfm.ts'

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
  /** The open drawing sheet, as the Drawing workspace's tools read it; null
   *  (or absent) when no sheet is open. */
  drawing?: DrawingState | null
  /** The Assembly workspace, as its tools read it; absent outside it. */
  assembly?: AssemblyToolState | null
  /** The Simulate workspace's study, as its tools read it. */
  sim?: SimToolState | null
  /** The DFM workspace's check, as its tools read it. */
  dfm?: DfmToolState | null
}

/** What the Assembly workspace's commands read (`stores/assembly-tools-store`). */
export interface AssemblyToolState {
  /** An assembly is open. */
  open: boolean
  /** Parts placed in it. */
  instances: number
  /** The kind names of its mates (`Revolute`, `Slider` ...). */
  mateKinds: readonly string[]
  /** The one placed part selected, and what it may do by hand
   *  (`lib/assembly-tools` placedRole); null for none or several. */
  selected: PlacedRole | null
  /** Joints the drive can move (Revolute, Slider, Cylindrical). */
  driveable: number
  /** The Assembly card has registered its handlers (it is on screen). */
  ready: boolean
}

/** What the Simulate workspace's commands read (`stores/sim-tools-store`). */
export interface SimToolState {
  /** The study has a part. */
  part: boolean
  /** The mesh on screen matches the settings. */
  meshed: boolean
  /** The first thing the set-up still lacks, in words; null when complete. */
  gap: string | null
  /** A result is on screen. */
  result: boolean
  /** A mesh or a run is under way. */
  busy: boolean
}

/** What the DFM workspace's commands read (`stores/dfm-tools-store`). */
export interface DfmToolState {
  /** A part to check. */
  part: boolean
  /** The report on screen for that part, or null. */
  report: Pick<DfmReport, 'pack' | 'verdicts'> | null
  /** The finding picked, and whether the kernel explained it with an
   *  animation. */
  focused: string | null
  animated: boolean
  running: boolean
  /** The process's settings in the panel are complete. */
  settingsOk: boolean
}

/** What the Drawing workspace's commands read (`stores/drawing-sheet-store`). */
export interface DrawingState {
  /** Views on the open sheet. */
  views: number
  /** A view is selected on the sheet. */
  viewSelected: boolean
  /** The projections already on the sheet (`front`, `top`, `isometric` ...). */
  viewKinds?: readonly string[]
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

/** Why a tool on the ribbon cannot run yet. Varun 2026-12-14: "put all the
 *  icons in .. we can connect the icons slowly as we evolve ... this needs to
 *  be comprehensive on the ui". Every tool SolidCraft offers is on our ribbon
 *  (`.scratch-solidcraft/parity-per-screen.md`); one we cannot run is greyed
 *  with one of these, never a button that does nothing or fakes a result.
 *  `ready`: the server or an agent tool already does it, the app has no
 *  panel for it (◐ in the parity map); `missing`: Roshera cannot do it (✗). */
export const NOT_YET = {
  ready: 'Not in the app yet -- Roshera can already do this; its panel is coming',
  missing: 'Not in Roshera yet',
} as const

export type NotYet = keyof typeof NOT_YET

/** Where a ribbon-only tool applies: the Part tabs, the Sketch tab, or both
 *  (Insert DXF and Change parameters are on both, as in SolidCraft), or the
 *  Drawing, Assembly, Simulate or DFM workspace's tabs. */
type On = 'part' | 'sketch' | 'both' | 'drawing' | 'assembly' | 'simulate' | 'dfm'

/** The tools on the ribbon that the app cannot run yet: [id, label, why, on].
 *  Each is on the ribbon in SolidCraft's place (`./ribbon.ts`) with its own
 *  icon (`lib/tool-glyphs`); connecting one means giving it a run and an
 *  availability rule of its own, and moving it out of this list. */
export const NOT_BUILT = [
  // Solid › Sketch: 3D sketches (the sketch solver is 2D only).
  ['sketch3d.new', '3D sketch', 'missing', 'part'],
  ['sketch3d.line', '3D line', 'missing', 'part'],
  ['sketch3d.arc', '3D arc', 'missing', 'part'],
  ['sketch3d.spline', '3D spline', 'missing', 'part'],
  ['sketch3d.control-spline', '3D control point spline', 'missing', 'part'],
  ['sketch3d.blend', '3D blend curve', 'missing', 'part'],
  ['sketch3d.point', '3D point', 'missing', 'part'],
  // Solid › Create
  ['model.hole', 'Hole', 'ready', 'part'],
  ['model.sweep', 'Sweep', 'ready', 'part'],
  ['model.loft', 'Loft', 'ready', 'part'],
  ['model.pipe', 'Pipe', 'ready', 'part'],
  ['model.coil', 'Coil', 'ready', 'part'],
  ['model.thread', 'Thread', 'missing', 'part'],
  ['create.wedge', 'Wedge', 'missing', 'part'],
  ['model.bounding-solid', 'Bounding solid', 'ready', 'part'],
  ['model.boundary-fill', 'Boundary fill', 'missing', 'part'],
  ['model.cell-grid', 'Cell grid', 'missing', 'part'],
  ['model.rib', 'Rib', 'missing', 'part'],
  ['model.web', 'Web', 'missing', 'part'],
  ['model.emboss', 'Emboss', 'missing', 'part'],
  ['model.dome', 'Dome', 'missing', 'part'],
  ['model.boss', 'Boss', 'missing', 'part'],
  ['model.lip', 'Lip', 'missing', 'part'],
  ['model.snap-fit', 'Snap fit', 'missing', 'part'],
  ['model.rest', 'Rest', 'missing', 'part'],
  ['model.shaft-spline', 'Shaft spline', 'missing', 'part'],
  // Solid › Modify
  ['model.vertex-chamfer', 'Vertex chamfer', 'missing', 'part'],
  ['model.draft', 'Draft', 'ready', 'part'],
  ['model.offset-face', 'Offset face', 'ready', 'part'],
  ['model.transform-face', 'Transform face', 'ready', 'part'],
  ['model.replace-face', 'Replace face', 'missing', 'part'],
  ['model.split-face', 'Split face', 'ready', 'part'],
  ['model.delete-face', 'Delete face', 'ready', 'part'],
  ['model.split-body', 'Split body', 'missing', 'part'],
  ['model.scale', 'Scale', 'ready', 'part'],
  ['model.finger-joint', 'Finger joint', 'missing', 'part'],
  ['model.dogbone', 'Dogbone', 'missing', 'part'],
  ['model.tab-slot', 'Tab and slot', 'missing', 'part'],
  ['sheet.convert', 'Convert to sheet metal', 'missing', 'part'],
  // Solid › Arrange
  ['model.align', 'Align', 'missing', 'part'],
  ['model.align-scan', 'Align scan', 'missing', 'part'],
  ['pattern.path', 'Pattern on path', 'ready', 'part'],
  // Configure (Solid, Sketch, Sheet Metal, Weldments): no configurations yet.
  ['manage.config-table', 'Configuration table', 'missing', 'both'],
  ['manage.configure', 'Configure', 'missing', 'both'],
  // Solid › Construct: planes, axes and points made from picks.
  ['construct.offset-plane', 'Offset plane', 'ready', 'part'],
  ['construct.angle-plane', 'Plane at angle', 'ready', 'part'],
  ['construct.midplane', 'Midplane', 'ready', 'part'],
  ['construct.plane-two-edges', 'Plane through two edges', 'missing', 'part'],
  ['construct.plane-axis-point', 'Plane through axis and point', 'missing', 'part'],
  ['construct.plane-three-points', 'Plane through three points', 'ready', 'part'],
  ['construct.tangent-plane', 'Tangent plane', 'missing', 'part'],
  ['construct.plane-along-path', 'Plane along path', 'missing', 'part'],
  ['construct.perpendicular-plane', 'Perpendicular plane', 'missing', 'part'],
  ['construct.plane-point-line', 'Plane through point, square to line', 'missing', 'part'],
  ['construct.axis-cylinder', 'Axis through cylinder, cone or torus', 'missing', 'part'],
  ['construct.axis-normal', 'Axis perpendicular to face', 'ready', 'part'],
  ['construct.axis-two-planes', 'Axis through two planes', 'missing', 'part'],
  ['construct.axis-two-points', 'Axis through two points', 'ready', 'part'],
  ['construct.axis-edge', 'Axis through edge', 'ready', 'part'],
  ['construct.point-vertex', 'Point at vertex', 'ready', 'part'],
  ['construct.point-two-edges', 'Point through two edges', 'missing', 'part'],
  ['construct.point-three-planes', 'Point through three planes', 'missing', 'part'],
  ['construct.point-centre', 'Point at centre of circle or sphere', 'missing', 'part'],
  ['construct.point-edge-plane', 'Point at edge and plane', 'missing', 'part'],
  ['construct.point-along-path', 'Point along path', 'ready', 'part'],
  ['construct.point-average', 'Point at average of points', 'missing', 'part'],
  // Surface
  ['surface.form', 'Form', 'missing', 'part'],
  ['surface.form-pipe', 'Form pipe', 'missing', 'part'],
  ['surface.form-surface', 'Form surface', 'missing', 'part'],
  ['surface.weld-forms', 'Weld refined forms', 'missing', 'part'],
  ['surface.import-blender', 'Import Blender forms', 'missing', 'part'],
  ['surface.export-blender', 'Export Blender forms', 'missing', 'part'],
  ['surface.extrude', 'Surface extrude', 'missing', 'part'],
  ['surface.revolve', 'Surface revolve', 'missing', 'part'],
  ['surface.sweep', 'Surface sweep', 'missing', 'part'],
  ['surface.loft', 'Surface loft', 'missing', 'part'],
  ['surface.thicken', 'Thicken', 'missing', 'part'],
  ['surface.boundary', 'Boundary surface', 'missing', 'part'],
  ['surface.patch', 'Patch', 'ready', 'part'],
  ['surface.offset', 'Offset surface', 'missing', 'part'],
  ['surface.midsurface', 'Midsurface', 'missing', 'part'],
  ['surface.ruled', 'Ruled surface', 'missing', 'part'],
  ['surface.blend', 'Blend surface', 'missing', 'part'],
  ['surface.trim', 'Trim surface', 'ready', 'part'],
  ['surface.untrim', 'Untrim', 'missing', 'part'],
  ['surface.extend', 'Extend surface', 'missing', 'part'],
  ['surface.stitch', 'Stitch', 'ready', 'part'],
  ['surface.unstitch', 'Unstitch', 'missing', 'part'],
  ['surface.reverse-normal', 'Reverse normal', 'missing', 'part'],
  ['surface.fair', 'Fair surface', 'missing', 'part'],
  ['surface.fillet', 'Surface fillet', 'missing', 'part'],
  ['surface.chamfer', 'Surface chamfer', 'missing', 'part'],
  ['surface.match', 'Match surface', 'missing', 'part'],
  ['surface.morph', 'Morph', 'missing', 'part'],
  ['surface.reduce-mesh', 'Reduce mesh', 'missing', 'part'],
  ['surface.convert-mesh', 'Convert mesh', 'missing', 'part'],
  ['surface.section-stack', 'Section stack', 'missing', 'part'],
  // Insert
  ['insert.mesh', 'Insert mesh', 'ready', 'part'],
  ['insert.point-cloud', 'Insert point cloud', 'missing', 'part'],
  ['insert.design', 'Insert design', 'ready', 'part'],
  ['insert.slicer', 'Send to slicer', 'missing', 'part'],
  ['insert.app', 'Send to app', 'missing', 'part'],
  ['insert.pcb', 'Insert PCB', 'missing', 'part'],
  ['insert.canvas', 'Canvas', 'missing', 'both'],
  ['insert.decal', 'Decal', 'missing', 'part'],
  ['insert.edit-canvas', 'Edit canvas', 'missing', 'part'],
  ['insert.dxf', 'Insert DXF', 'missing', 'both'],
  ['insert.svg', 'Insert SVG', 'missing', 'both'],
  ['insert.airfoil', 'Insert airfoil', 'missing', 'both'],
  ['insert.fastener', 'Insert fastener', 'missing', 'part'],
  ['insert.standard-parts', 'Standard parts', 'missing', 'part'],
  ['insert.part-size', 'Change part size', 'missing', 'part'],
  ['insert.gear', 'Insert gear', 'missing', 'part'],
  ['insert.part', 'Insert part', 'missing', 'part'],
  ['insert.edit-gear', 'Edit gear', 'missing', 'part'],
  ['insert.pulley', 'Insert pulley', 'missing', 'part'],
  ['insert.ordering-code', 'Insert part from ordering code', 'missing', 'part'],
  ['insert.update-links', 'Update links', 'missing', 'part'],
  ['insert.break-link', 'Break link', 'missing', 'part'],
  // Inspect
  ['annotate.note', 'Note', 'missing', 'part'],
  ['inspect.compare', 'Compare bodies', 'ready', 'part'],
  ['inspect.socket-reach', 'Socket reach', 'missing', 'part'],
  ['inspect.bom', 'Bill of materials', 'missing', 'part'],
  ['inspect.colours', 'Part colours', 'ready', 'part'],
  ['inspect.surface-types', 'Surface types', 'ready', 'part'],
  ['inspect.review', 'Review', 'missing', 'part'],
  ['inspect.zebra', 'Zebra', 'missing', 'part'],
  ['inspect.curvature-map', 'Curvature map', 'missing', 'part'],
  ['inspect.curvature-comb', 'Curvature comb', 'missing', 'part'],
  ['inspect.isocurve', 'Isocurve', 'missing', 'part'],
  ['inspect.control-net', 'Control net', 'missing', 'part'],
  ['inspect.min-radius', 'Minimum radius', 'ready', 'part'],
  ['inspect.environment-map', 'Environment map', 'missing', 'part'],
  ['inspect.continuity', 'Continuity analysis', 'ready', 'part'],
  ['inspect.design', 'Inspect design', 'ready', 'part'],
  // Annotate: notes and tolerances on the model itself
  ['annotate.plane', 'Annotation plane', 'missing', 'part'],
  ['annotate.dimension', '3D dimension', 'ready', 'part'],
  ['annotate.gdt', 'GD&T frame', 'ready', 'part'],
  ['annotate.datum', 'Datum feature', 'ready', 'part'],
  ['annotate.brush', '3D brush', 'missing', 'part'],
  // Manage
  ['manage.parameter-graph', 'Parameter graph', 'ready', 'part'],
  ['manage.move-parameter', 'Move parameter', 'missing', 'part'],
  ['manage.import-parameters', 'Import parameters', 'missing', 'part'],
  ['manage.export-parameters', 'Export parameters', 'missing', 'part'],
  ['manage.config-rules', 'Configuration rules', 'missing', 'part'],
  ['manage.config-preview', 'Preview configuration', 'missing', 'part'],
  ['manage.appearance', 'Appearance', 'ready', 'part'],
  ['manage.validate-material', 'Validate material data', 'missing', 'part'],
  ['manage.local-library', 'Local library', 'missing', 'part'],
  ['manage.export-library', 'Export design library', 'missing', 'part'],
  ['manage.apply-library', 'Apply library entry', 'missing', 'part'],
  ['manage.sheet-rules', 'Sheet metal rules', 'ready', 'part'],
  ['manage.plastic-rules', 'Plastic rules', 'ready', 'part'],
  ['manage.assign-plastic', 'Assign plastic rule', 'missing', 'part'],
  // View
  ['view.restore-named', 'Restore view', 'missing', 'part'],
  ['view.save-named', 'Save view', 'missing', 'part'],
  ['view.rename-named', 'Rename view', 'missing', 'part'],
  ['view.delete-named', 'Delete view', 'missing', 'part'],
  ['view.list-named', 'Named views', 'missing', 'part'],
  ['view.navigation-tool', 'Navigation tool', 'missing', 'part'],
  ['view.orbit', 'Continuous orbit', 'ready', 'part'],
  ['view.ground-shadow', 'Ground shadow', 'missing', 'part'],
  ['view.ribbon-tabs-only', 'Ribbon tabs only', 'missing', 'part'],
  ['view.box-select', 'Box select', 'missing', 'part'],
  ['view.lasso-select', 'Lasso select', 'missing', 'part'],
  ['view.sketch-filters', 'Sketch pick filters', 'missing', 'part'],
  // Sheet Metal
  ['sheet.flange', 'Flange', 'missing', 'part'],
  ['sheet.path-flange', 'Path flange', 'missing', 'part'],
  ['sheet.hem', 'Hem', 'missing', 'part'],
  ['sheet.fold', 'Fold', 'missing', 'part'],
  ['sheet.tab', 'Tab', 'missing', 'part'],
  ['sheet.perforate', 'Perforate', 'missing', 'part'],
  ['sheet.press-in', 'Press-in hardware', 'missing', 'part'],
  ['sheet.jog', 'Jog', 'missing', 'part'],
  ['sheet.recognize', 'Recognize sheet metal', 'ready', 'part'],
  ['sheet.unfold', 'Unfold', 'missing', 'part'],
  ['sheet.refold', 'Refold', 'missing', 'part'],
  ['sheet.flat-pattern', 'Flat pattern', 'missing', 'part'],
  ['sheet.corner-join', 'Corner join', 'missing', 'part'],
  ['sheet.export-dxf', 'Flat pattern as DXF', 'missing', 'part'],
  ['sheet.bend-table', 'Bend table', 'missing', 'part'],
  // Weldments
  ['weld.frame-member', 'Frame member', 'missing', 'part'],
  ['weld.weld', 'Weld', 'missing', 'part'],
  ['weld.end-cap', 'End cap', 'missing', 'part'],
  ['weld.plate', 'Mounting plate', 'missing', 'part'],
  ['weld.endplate', 'Endplate connector', 'missing', 'part'],
  ['weld.gusset', 'Gusset', 'missing', 'part'],
  ['weld.rotate-member', 'Rotate member', 'missing', 'part'],
  ['weld.trim-extend', 'Trim / extend', 'missing', 'part'],
  // Sketch › Create: construction lines (the solver has infinite lines)
  ['sketch.draw.xline', 'Construction line', 'ready', 'sketch'],
  ['sketch.draw.xline-horizontal', 'Horizontal construction line', 'ready', 'sketch'],
  ['sketch.draw.xline-vertical', 'Vertical construction line', 'ready', 'sketch'],
  ['sketch.draw.xline-angle', 'Construction line at angle', 'ready', 'sketch'],
  ['sketch.draw.xline-parallel', 'Parallel construction line', 'ready', 'sketch'],
  ['sketch.draw.xline-perpendicular', 'Perpendicular construction line', 'ready', 'sketch'],
  ['sketch.draw.xline-tangent-point', 'Tangent through a point', 'ready', 'sketch'],
  ['sketch.draw.xline-tangent-curve', 'Tangent at a curve point', 'ready', 'sketch'],
  ['sketch.draw.xline-common-tangent', 'Common tangent', 'ready', 'sketch'],
  ['sketch.draw.xline-bisector', 'Angle bisector', 'ready', 'sketch'],
  // Sketch › Create: the other shapes
  ['sketch.draw.rectangle-3pt', '3-point rectangle', 'ready', 'sketch'],
  ['sketch.draw.rounded-rectangle', 'Rounded rectangle', 'ready', 'sketch'],
  ['sketch.draw.circle-2pt', '2-point circle', 'missing', 'sketch'],
  ['sketch.draw.circle-3pt', '3-point circle', 'ready', 'sketch'],
  ['sketch.draw.slot-overall', 'Overall slot', 'ready', 'sketch'],
  ['sketch.draw.slot-centre', 'Centre point slot', 'ready', 'sketch'],
  ['sketch.draw.slot-arc3', '3-point arc slot', 'missing', 'sketch'],
  ['sketch.draw.slot-arc-centre', 'Centre point arc slot', 'missing', 'sketch'],
  ['sketch.draw.polygon-circumscribed', 'Circumscribed polygon', 'ready', 'sketch'],
  ['sketch.draw.polygon-edge', 'Edge polygon', 'ready', 'sketch'],
  ['sketch.draw.spline-fit', 'Fit point spline', 'missing', 'sketch'],
  ['sketch.draw.spline-degree5', 'Control point spline, degree 5', 'ready', 'sketch'],
  ['sketch.draw.infinite-line', 'Infinite line', 'ready', 'sketch'],
  ['sketch.draw.ellipse', 'Ellipse', 'ready', 'sketch'],
  ['sketch.draw.conic', 'Conic curve', 'missing', 'sketch'],
  ['sketch.draw.text', 'Text', 'missing', 'sketch'],
  ['sketch.draw.crosshairs', 'Coordinate crosshairs', 'missing', 'sketch'],
  ['sketch.draw.divide-curve', 'Divide curve', 'missing', 'sketch'],
  ['sketch.draw.equation-curve', 'Equation curve', 'missing', 'sketch'],
  // Sketch › Modify
  ['sketch.modify.transform', 'Transform', 'missing', 'sketch'],
  ['sketch.modify.clipboard', 'Copy, cut and paste', 'missing', 'sketch'],
  ['sketch.modify.group', 'Make group', 'missing', 'sketch'],
  ['sketch.modify.blend-curve', 'Blend curve', 'missing', 'sketch'],
  ['sketch.modify.merge-lines', 'Merge lines', 'missing', 'sketch'],
  ['sketch.modify.chamfer-angle', 'Chamfer: distance and angle', 'missing', 'sketch'],
  ['sketch.modify.chamfer-two', 'Chamfer: two distances', 'missing', 'sketch'],
  ['sketch.modify.break', 'Break', 'missing', 'sketch'],
  ['sketch.modify.scale', 'Sketch scale', 'missing', 'sketch'],
  ['sketch.modify.move', 'Move / copy', 'missing', 'sketch'],
  // Sketch › Constrain
  ['sketch.constrain.collinear', 'Collinear', 'ready', 'sketch'],
  ['sketch.constrain.curvature', 'Curvature', 'ready', 'sketch'],
  ['sketch.constrain.polygon', 'Polygon', 'missing', 'sketch'],
  ['sketch.constrain.auto', 'AutoConstrain', 'ready', 'sketch'],
  ['sketch.constrain.auto-datum', 'AutoConstrain from datum', 'missing', 'sketch'],
  ['sketch.constrain.constrainer', 'Sketch constrainer', 'missing', 'sketch'],
  // Sketch › Reference: geometry brought in from the part
  ['sketch.ref.project', 'Project', 'missing', 'sketch'],
  ['sketch.ref.intersect', 'Intersect', 'missing', 'sketch'],
  ['sketch.ref.include-3d', 'Include 3D geometry', 'missing', 'sketch'],
  ['sketch.ref.project-surface', 'Project to surface', 'ready', 'sketch'],
  ['sketch.ref.intersection-curve', 'Intersection curve', 'ready', 'sketch'],
  ['sketch.ref.spun-profile', 'Spun profile', 'ready', 'sketch'],
  ['sketch.ref.isoparametric', 'Isoparametric curve', 'missing', 'sketch'],
  ['sketch.ref.mesh-section', 'Fit curves to mesh section', 'missing', 'sketch'],
  // Sketch › Exit
  ['sketch.finish-auto', 'Finish with AutoConstrain', 'ready', 'sketch'],
  // Drawing › Layout (.scratch-solidcraft/parity-per-screen.md section 8;
  // vault specs/2026-12-03-drawing-tools-complete.md B and A): the kernel
  // builds section and detail views and aligns views, the app cannot ask yet.
  ['drawing.view.section', 'Section view', 'ready', 'drawing'],
  ['drawing.view.detail', 'Detail view', 'ready', 'drawing'],
  ['drawing.view.auxiliary', 'Auxiliary view', 'missing', 'drawing'],
  ['drawing.view.break', 'Break view', 'missing', 'drawing'],
  ['drawing.view.broken-out', 'Broken-out section', 'missing', 'drawing'],
  ['drawing.view.crop', 'Crop view', 'missing', 'drawing'],
  ['drawing.view.draft', 'Draft view', 'missing', 'drawing'],
  ['drawing.view.flat-pattern', 'Flat pattern view', 'missing', 'drawing'],
  ['drawing.view.align', 'Align views', 'ready', 'drawing'],
  ['drawing.view.rotate', 'Rotate view', 'missing', 'drawing'],
  ['drawing.sheet.add', 'Add sheet', 'missing', 'drawing'],
  ['drawing.sheet.move-to', 'Move to sheet', 'missing', 'drawing'],
  ['drawing.sheet.copy-to', 'Copy to sheet', 'missing', 'drawing'],
  ['drawing.sheet.border', 'Border and zones', 'missing', 'drawing'],
  ['drawing.sheet.standard', 'Drafting standard (ISO / ASME)', 'missing', 'drawing'],
  ['drawing.sheet.image', 'Image', 'missing', 'drawing'],
  ['drawing.sheet.sketch', 'Sheet sketch', 'missing', 'drawing'],
  ['drawing.sheet.hatch', 'Hatch', 'missing', 'drawing'],
  // Drawing › Annotate: the dimension route takes these (drawing tools C),
  // their panels are coming; frames and datums are the agent's GD&T tools,
  // and aligning is a layout verb. Notes, symbols, centre marks placed by
  // hand, tidying and spacing are not in Roshera yet (centre marks are drawn
  // only when the sheet is made).
  ['drawing.dimension.chamfer', 'Chamfer callout', 'ready', 'drawing'],
  ['drawing.dimension.pattern', 'Hole pattern callout (4×)', 'ready', 'drawing'],
  ['drawing.dimension.pcd', 'Pitch circle', 'ready', 'drawing'],
  ['drawing.dimension.thread', 'Thread callout', 'missing', 'drawing'],
  ['drawing.dimension.arc-length', 'Arc length', 'ready', 'drawing'],
  ['drawing.dimension.chain', 'Chain dimensions', 'ready', 'drawing'],
  ['drawing.dimension.baseline', 'Baseline dimensions', 'ready', 'drawing'],
  ['drawing.dimension.ordinate', 'Ordinate dimensions', 'ready', 'drawing'],
  ['drawing.dimension.restore', 'Restore a dimension', 'ready', 'drawing'],
  ['drawing.dimension.count', 'Count dimensions (4× R5)', 'ready', 'drawing'],
  ['drawing.dimension.restyle', 'Restyle as chain, baseline or ordinate', 'ready', 'drawing'],
  ['drawing.dimension.reattach', 'Reattach a dimension', 'ready', 'drawing'],
  ['drawing.dimension.delete', 'Delete an added dimension', 'ready', 'drawing'],
  ['drawing.note', 'Note', 'missing', 'drawing'],
  ['drawing.leader', 'Leader', 'missing', 'drawing'],
  ['drawing.general-notes', 'General notes', 'missing', 'drawing'],
  ['drawing.revision-cloud', 'Revision cloud', 'missing', 'drawing'],
  ['drawing.symbol.centre-mark', 'Centre mark', 'missing', 'drawing'],
  ['drawing.symbol.centre-line', 'Centre line', 'missing', 'drawing'],
  ['drawing.symbol.gdt', 'GD&T frame', 'ready', 'drawing'],
  ['drawing.symbol.datum', 'Datum feature', 'ready', 'drawing'],
  ['drawing.symbol.datum-target', 'Datum target', 'missing', 'drawing'],
  ['drawing.symbol.surface', 'Surface texture', 'missing', 'drawing'],
  ['drawing.symbol.weld', 'Weld symbol', 'missing', 'drawing'],
  ['drawing.tidy.dimensions', 'Tidy dimensions', 'missing', 'drawing'],
  ['drawing.tidy.align', 'Align annotations', 'ready', 'drawing'],
  ['drawing.tidy.space', 'Space annotations', 'missing', 'drawing'],
  // Drawing › Tables: one-part sheets today; the hole table is built only
  // when the sheet is made and holes crowd it, never placed by hand.
  ['drawing.table.parts-list', 'Parts list', 'missing', 'drawing'],
  ['drawing.table.bom', 'Bill of materials', 'missing', 'drawing'],
  ['drawing.table.balloon', 'Balloon', 'missing', 'drawing'],
  ['drawing.table.auto-balloon', 'Auto balloon', 'missing', 'drawing'],
  ['drawing.table.renumber', 'Renumber the parts list', 'missing', 'drawing'],
  ['drawing.table.hole', 'Hole table', 'missing', 'drawing'],
  ['drawing.table.revision', 'Revision table', 'missing', 'drawing'],
  ['drawing.table.general', 'General table', 'missing', 'drawing'],
  ['drawing.table.bend', 'Bend table', 'missing', 'drawing'],
  ['drawing.table.thread', 'Thread table', 'missing', 'drawing'],
  ['drawing.table.location', 'Location table', 'missing', 'drawing'],
  ['drawing.table.edit', 'Edit table', 'missing', 'drawing'],
  // Drawing › Review
  ['drawing.update', 'Update the sheet', 'ready', 'drawing'],
  ['drawing.compare', 'Compare sheets', 'missing', 'drawing'],
  ['drawing.replace-model', 'Replace model', 'missing', 'drawing'],
  ['drawing.revise', 'Revise', 'missing', 'drawing'],
  ['drawing.revision-tag', 'Revision tag', 'missing', 'drawing'],
  ['drawing.print', 'Print', 'missing', 'drawing'],
  // Assembly (.scratch-solidcraft/parity-per-screen.md section 6): another
  // document's design comes in through `/api/documents/import_ros`; the
  // ground is the solver's `ground` (the first part until then); joints'
  // limits and edits go through `/api/assembly/{id}/mate` and its PATCH;
  // connectors are placed by `/api/assembly/{id}/connector` (the card makes
  // them from face picks only); motion studies and exploded views are on the
  // retiring `/api/assemblies` namespace; the certificate is
  // `/api/assembly/{id}/certify`. Cam, Path and Symmetric are typed in the
  // kernel and refused by its solver (assembly-engine types.rs).
  ['asm.insert-design', 'Insert design', 'ready', 'assembly'],
  ['asm.standard-parts', 'Standard parts', 'missing', 'assembly'],
  ['asm.new-component', 'New component', 'missing', 'assembly'],
  ['asm.pattern', 'Pattern components', 'missing', 'assembly'],
  ['asm.mirror', 'Mirror components', 'missing', 'assembly'],
  ['asm.replace', 'Replace component', 'missing', 'assembly'],
  ['asm.ground', 'Ground', 'ready', 'assembly'],
  ['asm.align', 'Align', 'missing', 'assembly'],
  ['asm.capture-position', 'Capture position', 'missing', 'assembly'],
  ['asm.revert-position', 'Revert position', 'missing', 'assembly'],
  ['asm.rigid-group', 'Rigid group', 'missing', 'assembly'],
  ['asm.as-built', 'As-built joint', 'missing', 'assembly'],
  ['asm.joint-origin', 'Joint origin', 'ready', 'assembly'],
  ['asm.mate.limits', 'Joint limits', 'ready', 'assembly'],
  ['asm.mate.edit', 'Edit mate', 'ready', 'assembly'],
  ['asm.mate.cam', 'Cam', 'missing', 'assembly'],
  ['asm.mate.path', 'Path', 'missing', 'assembly'],
  ['asm.mate.symmetric', 'Symmetric', 'missing', 'assembly'],
  ['asm.motion-study', 'Motion study', 'ready', 'assembly'],
  ['asm.explode', 'Exploded view', 'ready', 'assembly'],
  ['asm.motion-trace', 'Motion trace', 'missing', 'assembly'],
  ['asm.certify', 'Certify the assembly', 'ready', 'assembly'],
  ['asm.contact.enable', 'Enable contact sets', 'missing', 'assembly'],
  ['asm.contact.new-set', 'New contact set', 'missing', 'assembly'],
  ['asm.contact.edit-set', 'Edit contact set', 'missing', 'assembly'],
  ['asm.contact.list-sets', 'List contact sets', 'missing', 'assembly'],
  ['asm.contact.disable', 'Disable contact', 'missing', 'assembly'],
  ['asm.bom', 'Bill of materials', 'missing', 'assembly'],
  ['asm.mass', 'Assembly mass properties', 'missing', 'assembly'],
  // Simulate: the kernel solves a linear static study on one part (sim-engine
  // study.rs: supports on faces, forces on faces spread evenly or as a pin
  // bearing). Every other study, load, support, contact and result is not in
  // Roshera yet.
  ['sim.study.frequency', 'Frequency (modal)', 'missing', 'simulate'],
  ['sim.study.buckling', 'Buckling', 'missing', 'simulate'],
  ['sim.study.thermal', 'Thermal', 'missing', 'simulate'],
  ['sim.study.fatigue', 'Fatigue', 'missing', 'simulate'],
  ['sim.study.drop', 'Drop test', 'missing', 'simulate'],
  ['sim.study.nonlinear', 'Nonlinear', 'missing', 'simulate'],
  ['sim.study.assembly', 'Assembly study', 'missing', 'simulate'],
  ['sim.support.elastic', 'Elastic support', 'missing', 'simulate'],
  ['sim.support.symmetry', 'Symmetry', 'missing', 'simulate'],
  ['sim.support.displacement', 'Prescribed displacement', 'missing', 'simulate'],
  ['sim.load.pressure', 'Pressure', 'missing', 'simulate'],
  ['sim.load.gravity', 'Gravity', 'missing', 'simulate'],
  ['sim.load.torque', 'Torque', 'missing', 'simulate'],
  ['sim.load.remote', 'Remote load', 'missing', 'simulate'],
  ['sim.load.centrifugal', 'Centrifugal', 'missing', 'simulate'],
  ['sim.load.thermal', 'Thermal load', 'missing', 'simulate'],
  ['sim.contact.bonded', 'Bonded contact', 'missing', 'simulate'],
  ['sim.contact.touching', 'Contact', 'missing', 'simulate'],
  // The result carries von Mises stress and displacement at every surface
  // node (lib/sim SurfaceField): a safety factor at each node (yield over
  // stress), a probe and an animation of the bent shape are the app's to
  // draw. Strain is not returned.
  ['sim.result.safety-factor', 'Safety factor plot', 'ready', 'simulate'],
  ['sim.result.strain', 'Strain', 'missing', 'simulate'],
  ['sim.result.probe', 'Probe', 'ready', 'simulate'],
  ['sim.result.animate', 'Animate', 'ready', 'simulate'],
  ['sim.report', 'Study report', 'missing', 'simulate'],
  ['sim.export', 'Export results', 'missing', 'simulate'],
  ['sim.compare', 'Compare studies', 'missing', 'simulate'],
  // DFM: the kernel's rule packs are the six processes the panel runs; each
  // takes every threshold as an optional field (lib/dfm DfmPackParams), the
  // panel offers a few of them.
  ['dfm.process.cnc-5axis', 'CNC milling (5-axis)', 'missing', 'dfm'],
  ['dfm.process.edm', 'Wire EDM', 'missing', 'dfm'],
  ['dfm.process.forging', 'Forging', 'missing', 'dfm'],
  ['dfm.process.extrusion', 'Extrusion', 'missing', 'dfm'],
  ['dfm.process.laser', 'Laser and waterjet cutting', 'missing', 'dfm'],
  ['dfm.process.welding', 'Welding', 'missing', 'dfm'],
  ['dfm.process.sla', '3D printing (SLA resin)', 'missing', 'dfm'],
  ['dfm.process.sls', '3D printing (SLS powder)', 'missing', 'dfm'],
  ['dfm.process.metal-am', '3D printing (metal)', 'missing', 'dfm'],
  ['dfm.check.rib', 'Rib thickness', 'missing', 'dfm'],
  ['dfm.check.boss', 'Boss design', 'missing', 'dfm'],
  ['dfm.check.thread', 'Threads', 'missing', 'dfm'],
  ['dfm.thresholds', 'Rule limits', 'ready', 'dfm'],
  ['dfm.report', 'DFM report', 'missing', 'dfm'],
  ['dfm.cost', 'Cost estimate', 'missing', 'dfm'],
  ['dfm.compare', 'Compare processes', 'missing', 'dfm'],
] as const satisfies readonly (readonly [string, string, NotYet, On])[]

export type NotBuiltId = (typeof NOT_BUILT)[number][0]

/** Tools a person already has, in a place the ribbon cannot open for them
 *  (the History strip's step menu, the browser's Datums row, the top bar) or
 *  as two steps: [id, label, where it is, on]. The ribbon lists them greyed
 *  with that place as the reason, so the whole product shows in one place
 *  without a button that pretends. */
export const ELSEWHERE = [
  ['model.edit-sketch', 'Edit sketch', "On the History strip: a sketch step's menu › Edit sketch", 'part'],
  ['model.revolve', 'Revolve', 'Draw the profile in a sketch, then Finish › Revolve', 'part'],
  ['model.delete-step', 'Delete step', "On the History strip: a step's menu › Remove this step and the ones after it", 'part'],
  ['construct.plane', 'Plane', "In the browser: the Datums row's + (New datum) › Plane", 'part'],
  ['construct.axis', 'Axis', "In the browser: the Datums row's + (New datum) › Axis", 'part'],
  ['construct.point', 'Point', "In the browser: the Datums row's + (New datum) › Point", 'part'],
  ['manage.parameters', 'Change parameters', 'Pick a step on the History strip: its sizes open under the browser', 'both'],
  ['inspect.play-history', 'Play history', 'Drag along the History strip to see the part at each step', 'part'],
  ['inspect.dependents', 'Feature dependents', 'On the History strip: open the map, which links each feature to what it feeds', 'part'],
  ['manage.material', 'Physical material', "Set per study in the Simulate workspace, or in a drawing's title block", 'part'],
  ['manage.units', 'Units', 'In the top bar: the units menu', 'part'],
  ['manage.compute-all', 'Compute all', 'On the History strip: open the map › Rebuild & certify', 'part'],
  ['manage.checkpoint', 'Checkpoint', "On the History strip: the ◈ checkpoint button", 'part'],
  ['manage.restore-checkpoint', 'Restore checkpoint', "Pick the step on the History strip, then its menu › Remove the steps after this one", 'part'],
  ['view.navigation-bar', 'Navigation bar', 'Always on screen in Roshera: the view bar under the model', 'part'],
  ['view.browser', 'Browser', 'Always on screen in Roshera: fold it with its own header', 'part'],
  ['view.history', 'History timeline', 'Always on screen in Roshera: the History strip', 'part'],
  ['sketch.draw.midpoint-line', 'Midpoint line', 'Two steps: draw a Line, then add a Midpoint constraint', 'sketch'],
  ['sketch.draw.rectangle-edge-centre', 'Edge centre rectangle', 'Two steps: draw a Rectangle, then a Midpoint constraint on its edge', 'sketch'],
  ['sketch.draw.circle-2tan', '2-tangent circle', 'Two steps: draw a Circle, then a Tangent constraint to each line', 'sketch'],
  ['sketch.draw.circle-3tan', '3-tangent circle', 'Two steps: draw a Circle, then a Tangent constraint to each of the three', 'sketch'],
  ['sketch.draw.arc-tangent', 'Tangent arc', 'Two steps: draw an Arc, then add a Tangent constraint', 'sketch'],
  ['sketch.report', 'Sketch report', 'The sketch bar shows how many degrees of freedom are left', 'sketch'],
  ['drawing.view.base', 'Base view', 'Top left: the drawing menu › New drawing from a part (its views come with it)', 'drawing'],
  ['drawing.view.move', 'Move view', 'Click a view on the sheet, then drag it', 'drawing'],
  ['drawing.view.scale', 'View scale', 'Right-click a view › Scale', 'drawing'],
  ['drawing.dimension.from-model', 'Dimensions from the model', 'Made with the sheet: a new drawing is dimensioned from the part', 'drawing'],
  ['drawing.dimension.change-part', 'Change the part from a dimension', 'Click a dimension on the sheet and type its new size', 'drawing'],
  // Assembly: the two mates SolidWorks users reach for first are joints here
  // (the same constraint, named by the motion it leaves).
  ['asm.mate.coincident', 'Coincident', 'Use Planar: the two faces sit flush and can still slide and turn on each other', 'assembly'],
  ['asm.mate.concentric', 'Concentric', 'Use Cylindrical: the two axes line up and the part can still turn and slide on them', 'assembly'],
  ['asm.open', 'Open an assembly', "In the Assembly card: click the assembly's name for the list", 'assembly'],
  ['asm.mate.delete', 'Delete a mate', "In the Assembly card: a mate's ✕", 'assembly'],
  ['asm.dof', 'Degrees of freedom', 'Always on screen: the Assembly card says what each part can still do', 'assembly'],
  // Simulate: set in the study's own steps.
  ['sim.accuracy', 'Accuracy', 'Run step: Accuracy, under the safety factor', 'simulate'],
  ['sim.mesh.quality', 'Mesh quality', 'Mesh step: shown under the mesh once it is made', 'simulate'],
  ['sim.assumptions', 'Assumptions', 'Under the result: Show the assumptions', 'simulate'],
  // DFM
  ['dfm.part', 'Part to check', 'The Manufacturability card: Part', 'dfm'],
] as const satisfies readonly (readonly [string, string, string, On])[]

export type ElsewhereId = (typeof ELSEWHERE)[number][0]

/** The DFM workspace's checks, reached from the Inspect tab as SolidCraft
 *  lists them: [id, label, what the workspace checks]. */
export const DFM_CHECKS = [
  ['inspect.draft-analysis', 'Draft analysis', 'draft'],
  ['inspect.access', 'Access analysis', 'tool access'],
  ['inspect.overhang', 'Overhang analysis', 'overhang'],
  ['inspect.thickness', 'Thickness analysis', 'wall thickness'],
] as const

/** The Drawing workspace's tools that run (Varun 2026-12-15: "even in
 *  drawing ... there are no annotate tools, no measuring tools"). Each is a
 *  ribbon command on the Drawing tabs (`./ribbon.ts` DRAWING_TABS), run by
 *  the open sheet's own handlers (`stores/drawing-sheet-store`). */
export const DRAWING_VIEWS = [
  ['front', 'Front'],
  ['top', 'Top'],
  ['right', 'Right'],
  ['left', 'Left'],
  ['bottom', 'Bottom'],
] as const

/** Measure on the sheet (`lib/sheet-measure` MeasureMode): [id, mode, label]. */
export const DRAWING_MEASURES = [
  ['drawing.measure', 'any', 'Measure'],
  ['drawing.measure.distance', 'distance', 'Measure distance'],
  ['drawing.measure.angle', 'angle', 'Measure angle'],
  ['drawing.measure.radius', 'radius', 'Measure radius and diameter'],
  ['drawing.measure.paper', 'paper', 'Measure on the paper (between views)'],
] as const

/** Add a dimension the kernel measures: [id, mode, label]. */
export const DRAWING_DIMENSIONS = [
  ['drawing.dimension.add', 'smart', 'Add dimension'],
  ['drawing.dimension.round', 'round', 'Diameter or radius dimension'],
  ['drawing.dimension.angle', 'angle', 'Angle dimension'],
  ['drawing.dimension.hole', 'hole', 'Hole callout'],
] as const

/** What the Annotate menu taught: each starts by clicking a dimension on
 *  the sheet (its property card holds the change). [id, label, how]. */
export const DRAWING_DIMENSION_EDITS = [
  ['drawing.annotate.tolerance', 'Tolerance or fit', 'Click a dimension, then set ±, two deviations, limits, an ISO 286 fit (H7, g6), basic or reference.'],
  ['drawing.annotate.text', 'Dimension text', 'Click a dimension, then write before or after its value: 4X, TYP, THRU, a thread such as M12x1.75-6H.'],
  ['drawing.annotate.move', 'Move or suppress a dimension', 'Drag a dimension to move it. Click it to take it off the sheet on your name; the certificate lists it as waived.'],
] as const

export const DRAWING_EXPORTS = [
  ['pdf', 'PDF', 'for review and the shop floor'],
  ['dxf', 'DXF', 'to edit in another CAD tool'],
  ['svg', 'SVG', 'for the web'],
] as const

/** The Assembly workspace's mate tools: each starts adding that mate (a
 *  face on each part, then its value or the joints it couples). */
export const ASM_MATES = MATE_TOOLS.map((t) => [`asm.mate.${t.id}` as const, t.label, t.id] as const)

/** The Simulate workspace's supports: [id, the kernel's kind, label]. */
export const SIM_SUPPORTS = [
  ['sim.support.fixed', 'fixed', 'Fixed support'],
  ['sim.support.bolted', 'bolt_clamp', 'Bolted'],
  ['sim.support.pin', 'pin', 'Pin in hole'],
  ['sim.support.slider', 'slider', 'Slider (on a surface)'],
] as const

/** Its forces: [id, how the force spreads over its faces, label]. */
export const SIM_LOADS = [
  ['sim.load.force', 'even', 'Force'],
  ['sim.load.bearing', 'bearing', 'Bearing load (pin in hole)'],
] as const

/** Its result views: [id, label]. */
export const SIM_RESULTS = [
  ['sim.result.stress', 'Stress'],
  ['sim.result.displacement', 'Displacement'],
] as const

/** The DFM workspace's processes: [id, the kernel's pack, label]. */
export const DFM_PROCESS_TOOLS = [
  ['dfm.process.cnc-milling', 'cnc_3_axis', 'CNC milling (3-axis)'],
  ['dfm.process.cnc-turning', 'cnc_turning', 'CNC turning'],
  ['dfm.process.sheet-metal', 'sheet_metal', 'Sheet metal'],
  ['dfm.process.casting', 'casting', 'Die casting'],
  ['dfm.process.injection', 'injection_molding', 'Injection moulding'],
  ['dfm.process.fdm', 'fdm', '3D printing (FDM)'],
] as const

/** Its checks (`lib/dfm-checks`): each shows its finding on the part. */
export const DFM_CHECK_TOOLS = DFM_CHECK_LIST.map(([check, label]) => [`dfm.check.${check}` as const, label, check] as const)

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
  | 'account.password'
  | 'account.agent-keys'
  | 'account.sign-out'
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
  | 'view.fit'
  | 'view.visual-style'
  | (typeof DFM_CHECKS)[number][0]
  | 'inspect.check-contact'
  | `drawing.view.${(typeof DRAWING_VIEWS)[number][0]}`
  | DrawingToolId
  | AssemblyToolId
  | SimToolId
  | DfmToolId
  | NotBuiltId
  | ElsewhereId

/** The Assembly workspace's built tools. */
export type AssemblyToolId =
  | 'asm.new'
  | 'asm.add-part'
  | 'asm.remove-part'
  | 'asm.move'
  | 'asm.rotate'
  | `asm.mate.${MateToolId}`
  | 'asm.solve'
  | 'asm.drive'
  | 'asm.clearance'

/** The Simulate workspace's built tools. */
export type SimToolId =
  | 'sim.study.static'
  | 'sim.part'
  | (typeof SIM_SUPPORTS)[number][0]
  | (typeof SIM_LOADS)[number][0]
  | 'sim.material'
  | 'sim.mesh.settings'
  | 'sim.mesh.make'
  | 'sim.mesh.local'
  | 'sim.mesh.refine'
  | 'sim.goal'
  | 'sim.run'
  | (typeof SIM_RESULTS)[number][0]
  | 'sim.result.deformed'
  | 'sim.change-setup'

/** The DFM workspace's built tools. */
export type DfmToolId = (typeof DFM_PROCESS_TOOLS)[number][0] | 'dfm.run' | `dfm.check.${DfmCheck}` | 'dfm.why' | 'dfm.show-all'

/** The Drawing workspace's built tools other than adding a projected view. */
export type DrawingToolId =
  | 'drawing.view.isometric'
  | 'drawing.view.hidden-lines'
  | 'drawing.view.delete'
  | 'drawing.sheet.size'
  | 'drawing.sheet.first-angle'
  | 'drawing.sheet.third-angle'
  | 'drawing.sheet.title-block'
  | (typeof DRAWING_MEASURES)[number][0]
  | (typeof DRAWING_DIMENSIONS)[number][0]
  | (typeof DRAWING_DIMENSION_EDITS)[number][0]
  | 'drawing.check'
  | 'drawing.revision'
  | `drawing.export.${(typeof DRAWING_EXPORTS)[number][0]}`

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
const DRAWING: readonly Context[] = ['drawing']
const ASSEMBLY: readonly Context[] = ['assembly']
const SIMULATE: readonly Context[] = ['simulate']
const DFM: readonly Context[] = ['dfm']
const ON: Record<On, readonly Context[]> = { part: PART, sketch: SKETCH, both: [...PART, ...SKETCH], drawing: DRAWING, assembly: ASSEMBLY, simulate: SIMULATE, dfm: DFM }

// The Assembly workspace's rules.
const needsAssembly = (s: AppState) => (s.assembly?.open ? null : 'Make or open an assembly first (the + in the Assembly card)')
const needsTwoPlaced = (s: AppState) => needsAssembly(s) ?? ((s.assembly?.instances ?? 0) >= 2 ? null : 'Place two parts first (Add part)')
const needsPlaced = (s: AppState) => needsAssembly(s) ?? (s.assembly?.selected ? null : 'Click one placed part first')
const needsMovable = (s: AppState) =>
  needsPlaced(s) ??
  (s.assembly?.selected === 'ground'
    ? 'The first part placed is the ground: it never moves (move another part)'
    : s.assembly?.selected === 'held'
      ? 'Its mates hold it in place: drive a joint, or change a mate'
      : null)
// The Simulate workspace's rules.
const needsSimPart = (s: AppState) => (s.sim?.part ? null : 'This document has no parts yet')
const simIdle = (s: AppState) => needsSimPart(s) ?? (s.sim?.busy ? 'The study is busy (a mesh or a run is under way)' : null)
const needsResult = (s: AppState) => (s.sim?.result ? null : 'Run the study first (Run › Run study)')
// The DFM workspace's rules.
const needsDfmPart = (s: AppState) => (s.dfm?.part ? null : 'This document has no parts yet')
const needsSheet = (s: AppState) => (s.drawing ? null : 'Open a drawing first (the drawing menu at the top left)')
const needsViews = (s: AppState) => needsSheet(s) ?? (s.drawing && s.drawing.views > 0 ? null : 'The sheet has no views yet')
const needsView = (s: AppState) => needsSheet(s) ?? (s.drawing?.viewSelected ? null : 'Click a view on the sheet first')
/** A standard view is added once: the Sheet panel's + offers only the ones missing. */
const viewMissing = (kind: string, name: string) => (s: AppState) =>
  needsViews(s) ?? (s.drawing?.viewKinds?.includes(kind) ? `${name.toUpperCase()} is already on the sheet` : null)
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
  { id: 'account.password', label: 'Change password', group: 'Account', where: EVERYWHERE, keywords: ['password', 'account', 'security'] },
  { id: 'account.agent-keys', label: 'Agent keys', group: 'Account', where: EVERYWHERE, keywords: ['api key', 'token', 'agent', 'claude', 'mcp', 'connect', 'access'] },
  { id: 'account.sign-out', label: 'Sign out', group: 'Account', where: EVERYWHERE, keywords: ['log out', 'logout', 'leave', 'account'] },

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

  // Built: View and Inspect tools SolidCraft lists, run here by the view
  // bar's own actions and the DFM and Assembly workspaces.
  { id: 'view.fit', label: 'Fit all', group: 'View', where: SCENE, keywords: ['zoom', 'fit', 'home', 'all'], available: needsParts },
  { id: 'view.visual-style', label: 'Visual style', group: 'View', where: SCENE, keywords: ['display', 'shaded', 'edges', 'sketch', 'style'] },
  ...DFM_CHECKS.map(([id, label, what]): CatalogEntry => ({ id, label, group: 'Inspect', where: PART, keywords: ['dfm', 'manufacturing', 'check', what] })),
  { id: 'inspect.check-contact', label: 'Check contact', group: 'Inspect', where: PART, keywords: ['clearance', 'contact', 'assembly', 'motion'] },

  // The Drawing workspace: its views, sheet, measuring and dimensioning.
  ...DRAWING_VIEWS.map(([kind, name]): CatalogEntry => ({ id: `drawing.view.${kind}`, label: `${name} view`, group: 'Drawing', where: DRAWING, keywords: ['projected view', 'add view', kind], available: viewMissing(kind, name) })),
  { id: 'drawing.view.isometric', label: 'Pictorial view (isometric)', group: 'Drawing', where: DRAWING, keywords: ['isometric', 'iso', 'pictorial', 'add view'], available: viewMissing('isometric', 'Isometric') },
  { id: 'drawing.view.hidden-lines', label: 'Show or remove hidden lines', group: 'Drawing', where: DRAWING, keywords: ['hidden', 'dashed', 'hlr'], available: needsView },
  { id: 'drawing.view.delete', label: 'Delete the view', group: 'Drawing', where: DRAWING, keywords: ['remove view'], available: needsView },
  { id: 'drawing.sheet.size', label: 'Sheet size and scale', group: 'Drawing', where: DRAWING, keywords: ['paper', 'a3', 'a4', 'scale', 'portrait', 'landscape'], available: needsSheet },
  { id: 'drawing.sheet.first-angle', label: 'First-angle projection (ISO)', group: 'Drawing', where: DRAWING, keywords: ['projection', 'iso', 'first angle'], available: needsSheet },
  { id: 'drawing.sheet.third-angle', label: 'Third-angle projection (ASME)', group: 'Drawing', where: DRAWING, keywords: ['projection', 'asme', 'third angle'], available: needsSheet },
  { id: 'drawing.sheet.title-block', label: 'Title block', group: 'Drawing', where: DRAWING, keywords: ['title', 'material', 'drawn by', 'approved'], available: needsSheet },
  ...DRAWING_MEASURES.map(([id, , label]): CatalogEntry => ({ id, label, group: 'Drawing: measure', where: DRAWING, keywords: ['measure', 'distance', 'angle', 'radius', 'diameter', 'gap'], available: needsViews })),
  ...DRAWING_DIMENSIONS.map(([id, , label]): CatalogEntry => ({ id, label, group: 'Drawing: annotate', where: DRAWING, keywords: ['dimension', 'add dimension', 'size', 'callout'], available: needsViews })),
  ...DRAWING_DIMENSION_EDITS.map(([id, label]): CatalogEntry => ({ id, label, group: 'Drawing: annotate', where: DRAWING, keywords: ['dimension', 'tolerance', 'fit', 'text', 'suppress'], available: needsSheet })),
  { id: 'drawing.check', label: 'Check the sheet', group: 'Drawing', where: DRAWING, keywords: ['check', 'verify', 'overlap', 'quality'], available: needsSheet },
  { id: 'drawing.revision', label: 'Revision (in the title block)', group: 'Drawing', where: DRAWING, keywords: ['revision', 'rev'], available: needsSheet },
  ...DRAWING_EXPORTS.map(([fmt, name]): CatalogEntry => ({ id: `drawing.export.${fmt}`, label: `Export the drawing as ${name}`, group: 'Drawing', where: DRAWING, keywords: ['download', 'export', fmt], available: needsSheet })),

  // The Assembly workspace: the Assembly card's own actions, a mate tool per
  // kind the kernel enforces, Move and Rotate by hand, and driving a joint.
  { id: 'asm.new', label: 'New assembly', group: 'Assembly', where: ASSEMBLY, keywords: ['assembly', 'new', 'create'], available: (s) => (s.assembly?.ready ? null : 'The Assembly card is not open yet') },
  { id: 'asm.add-part', label: 'Add a part', group: 'Assembly', where: ASSEMBLY, keywords: ['insert', 'component', 'instance', 'place'], available: (s) => needsAssembly(s) ?? needsParts(s) },
  { id: 'asm.remove-part', label: 'Remove the part', group: 'Assembly', where: ASSEMBLY, keywords: ['delete', 'component', 'instance'], available: needsPlaced },
  { id: 'asm.move', label: 'Move a part by hand', group: 'Assembly', where: ASSEMBLY, keywords: ['move', 'drag', 'translate', 'occurrence', 'position'], available: needsMovable },
  { id: 'asm.rotate', label: 'Rotate a part by hand', group: 'Assembly', where: ASSEMBLY, keywords: ['rotate', 'turn', 'occurrence', 'position'], available: needsMovable },
  ...ASM_MATES.map(
    ([id, label, tool]): CatalogEntry => ({
      id,
      label: `${label} mate`,
      group: 'Assembly: mates',
      where: ASSEMBLY,
      keywords: ['mate', 'joint', 'constraint', tool],
      available: (s) => needsTwoPlaced(s) ?? couplingRefusal(tool, s.assembly?.mateKinds ?? []),
    }),
  ),
  { id: 'asm.solve', label: 'Solve the mates', group: 'Assembly', where: ASSEMBLY, keywords: ['solve', 'rebuild', 'update', 'place'], available: needsAssembly },
  {
    id: 'asm.drive',
    label: 'Drive a joint',
    group: 'Assembly: motion',
    where: ASSEMBLY,
    keywords: ['drive', 'motion', 'turn', 'slide', 'joint', 'drag'],
    available: (s) => needsAssembly(s) ?? ((s.assembly?.driveable ?? 0) > 0 ? null : 'Add a Revolute, Slider or Cylindrical joint first'),
  },
  { id: 'asm.clearance', label: 'Clearance through every motion', group: 'Assembly: check', where: ASSEMBLY, keywords: ['interference', 'clash', 'contact', 'clearance', 'collision'], available: needsTwoPlaced },

  // The Simulate workspace: each opens its step in the study's panel and
  // does what that step's own button does.
  { id: 'sim.study.static', label: 'Static strength study', group: 'Simulate', where: SIMULATE, keywords: ['static', 'stress', 'fea', 'strength', 'linear'] },
  { id: 'sim.part', label: 'Part to study', group: 'Simulate', where: SIMULATE, keywords: ['part', 'body'], available: needsSimPart },
  ...SIM_SUPPORTS.map(([id, , label]): CatalogEntry => ({ id, label, group: 'Simulate: supports', where: SIMULATE, keywords: ['fixture', 'support', 'restraint', 'boundary condition'], available: simIdle })),
  ...SIM_LOADS.map(([id, , label]): CatalogEntry => ({ id, label, group: 'Simulate: loads', where: SIMULATE, keywords: ['load', 'force', 'newton'], available: simIdle })),
  { id: 'sim.material', label: 'Material', group: 'Simulate', where: SIMULATE, keywords: ['material', 'steel', 'aluminium', 'modulus', 'yield'], available: needsSimPart },
  { id: 'sim.mesh.settings', label: 'Mesh settings', group: 'Simulate: mesh', where: SIMULATE, keywords: ['mesh', 'element size', 'density'], available: needsSimPart },
  { id: 'sim.mesh.make', label: 'Make the mesh', group: 'Simulate: mesh', where: SIMULATE, keywords: ['mesh', 'generate'], available: simIdle },
  { id: 'sim.mesh.local', label: 'Finer mesh on faces', group: 'Simulate: mesh', where: SIMULATE, keywords: ['mesh', 'local', 'refine', 'control'], available: simIdle },
  { id: 'sim.mesh.refine', label: 'Refine at the peak', group: 'Simulate: mesh', where: SIMULATE, keywords: ['adaptive', 'refine', 'convergence'], available: needsSimPart },
  { id: 'sim.goal', label: 'Safety factor goal', group: 'Simulate', where: SIMULATE, keywords: ['safety factor', 'goal', 'fos'], available: needsSimPart },
  {
    id: 'sim.run',
    label: 'Run the study',
    group: 'Simulate',
    where: SIMULATE,
    keywords: ['run', 'solve', 'analyse'],
    available: (s) => simIdle(s) ?? (s.sim?.meshed ? null : 'Make the mesh first (Mesh › Make mesh)') ?? (s.sim?.gap ? `First: ${s.sim.gap}` : null),
  },
  ...SIM_RESULTS.map(([id, label]): CatalogEntry => ({ id, label: `Show ${label.toLowerCase()}`, group: 'Simulate: results', where: SIMULATE, keywords: ['result', 'plot', 'colour', label.toLowerCase()], available: needsResult })),
  { id: 'sim.result.deformed', label: 'Show the bent shape', group: 'Simulate: results', where: SIMULATE, keywords: ['deformed', 'deflection', 'displaced'], available: needsResult },
  { id: 'sim.change-setup', label: 'Change the set-up', group: 'Simulate', where: SIMULATE, keywords: ['edit', 'setup', 'again'], available: needsResult },

  // The DFM workspace: choose the process, run its rules, look at a finding.
  ...DFM_PROCESS_TOOLS.map(([id, , label]): CatalogEntry => ({ id, label, group: 'DFM: process', where: DFM, keywords: ['process', 'manufacturing', 'dfm', label.toLowerCase()] })),
  { id: 'dfm.run', label: 'Run the check', group: 'DFM', where: DFM, keywords: ['run', 'check', 'dfm', 'manufacturability'], available: (s) =>
      needsDfmPart(s) ?? (s.dfm?.running ? 'The check is running' : s.dfm?.settingsOk === false ? 'A setting of the process is not a number (the Manufacturability card)' : null) },
  ...DFM_CHECK_TOOLS.map(([id, label, check]): CatalogEntry => ({ id, label, group: 'DFM: checks', where: DFM, keywords: ['dfm', 'finding', 'rule', check], available: (s) => checkRefusal(s.dfm?.report ?? null, check) })),
  { id: 'dfm.why', label: 'Show why (the kernel’s explanation)', group: 'DFM', where: DFM, keywords: ['explain', 'animation', 'why'], available: (s) => (s.dfm?.focused && s.dfm.animated ? null : 'Pick a finding to fix (a red one) first') },
  { id: 'dfm.show-all', label: 'Show every finding', group: 'DFM', where: DFM, keywords: ['all', 'clear', 'findings'], available: (s) => (s.dfm?.focused ? null : 'Every finding is already shown') },

  // The rest of the product, greyed with the reason (NOT_BUILT, ELSEWHERE).
  ...NOT_BUILT.map(([id, label, why, on]): CatalogEntry => ({ id, label, group: 'Coming', where: ON[on], available: () => NOT_YET[why] })),
  ...ELSEWHERE.map(([id, label, place, on]): CatalogEntry => ({ id, label, group: 'Elsewhere', where: ON[on], available: () => place })),
]

/** A command's entry by id. */
export function catalogEntry(id: CommandId): CatalogEntry | undefined {
  return CATALOG.find((c) => c.id === id)
}

/** The shortcut a menu prints beside a command (its first), if any. */
export function shortcutOf(id: CommandId): string | undefined {
  return catalogEntry(id)?.shortcuts?.[0]
}
