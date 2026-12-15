/**
 * What the app's commands do (U1): each catalogue entry (`./catalog.ts`)
 * bound by id to its action, and the one `runCommand` every surface and the
 * agent go through. `RUNS` is keyed by every `CommandId`, so a command
 * without an action -- or an action without a command -- does not compile.
 */

import { invalidate } from '@react-three/fiber'
import * as THREE from 'three'
import { availability, type Context } from '@/lib/commands/core'
import {
  CATALOG,
  DFM_CHECKS,
  DRAWING_DIMENSION_EDITS,
  DRAWING_DIMENSIONS,
  DRAWING_EXPORTS,
  DRAWING_MEASURES,
  DRAWING_VIEWS,
  ELSEWHERE,
  EXPORTS,
  NOT_BUILT,
  PICKS,
  PRIMITIVES,
  SKETCH_CONSTRAINTS,
  SKETCH_DRAW,
  SKETCH_MODIFY,
  VIEWS,
  type AppState,
  type BenchState,
  type CatalogEntry,
  type CommandId,
  type SketchConstraint,
} from '@/lib/commands/catalog'
import { constraintsFor } from '@/lib/sketch-bench'
import {
  sendDirectBoolean,
  sendDirectGeometry,
  sendDirectInterference,
  sendDirectMassProperties,
  sendDirectMeasureDistance,
  sendDirectMeasureFaces,
  toggleSectionViewWithFeedback,
} from '@/lib/model-actions'
import { closeTool, commitTool, openTool } from '@/lib/tools/tools'
import { escapeStep } from '@/lib/tools/fields'
import { useToolStore } from '@/stores/tool-store'
import { timelineAction } from '@/lib/history'
import { exportSceneAs } from '@/lib/export-api'
import { newDocument } from '@/lib/documents-api'
import { runNewProject } from '@/lib/new-project'
import { openGuide } from '@/lib/first-run'
import { confirmNewDocument } from '@/lib/confirm-new-document'
import { deleteAllParts, deleteSelectedParts } from '@/lib/delete-parts-actions'
import { WORKSPACES } from '@/lib/workspaces'
import { displayModeOf, displayModeSettings, type DisplayMode } from '@/lib/display-mode'
import { useActionErrorStore } from '@/stores/action-error-store'
import { useBlackboardStore } from '@/stores/blackboard-store'
import { useCommandPaletteStore } from '@/stores/command-palette-store'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { FRAME_FIT, useSceneStore } from '@/stores/scene-store'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { useThemeStore } from '@/stores/theme-store'
import { toggleSheetTool, useDrawingSheetStore, type SheetHandlers } from '@/stores/drawing-sheet-store'

type Run = () => void | Promise<unknown>

/** The app now, as the availability rules read it. The sketch bench and the
 *  older sketch panel both own the keys while open: either is "sketch". */
export function appState(): AppState {
  const scene = useSceneStore.getState()
  const bench = useSketchBench.getState()
  const context: Context =
    bench.sketchId !== null ? 'sketch' : scene.sketch.active ? 'sketch-panel' : (useDocModeStore.getState().mode ?? 'part')
  return {
    context,
    selectedParts: scene.selectedIds.size,
    parts: scene.objectOrder.length,
    facesPicked: scene.subElementSelections.filter((s) => s.type === 'face').length,
    toolOpen: useToolStore.getState().id !== null,
    bench: bench.sketchId === null ? null : benchState(),
    drawing: drawingState(),
  }
}

/** The open drawing sheet as its commands read it; null when none is open. */
function drawingState(): AppState['drawing'] {
  const { sheet, handlers } = useDrawingSheetStore.getState()
  return sheet && handlers ? { views: sheet.views, viewSelected: sheet.viewSelected, viewKinds: sheet.viewKinds } : null
}

/** Run one of the open sheet's own handlers (availability has already said
 *  a sheet is open). */
function onSheet(run: (h: SheetHandlers) => void): void {
  const h = useDrawingSheetStore.getState().handlers
  if (h) run(h)
}

/** The sketch bench as its commands read it. */
function benchState(): BenchState {
  const b = useSketchBench.getState()
  const m = b.summary
  const drawn = m ? m.lines.length + m.circles.length + (m.arcs?.length ?? 0) + (m.splines?.length ?? 0) : 0
  return {
    selected: b.selection.length,
    offers: constraintsFor(b.selection)
      .map((o) => o.kind)
      .filter((k): k is SketchConstraint => SKETCH_CONSTRAINTS.some(([kind]) => kind === k)),
    onePoint: b.selection.length === 1 && 'Point' in b.selection[0],
    constraintSelected: b.selectedConstraint !== null,
    undoable: b.history.length,
    empty: drawn === 0,
    busy: b.busy,
  }
}

const bench = () => useSketchBench.getState()

/** Apply the constraint the selection takes of this kind. */
function constrain(kind: SketchConstraint): void {
  const offer = constraintsFor(bench().selection).find((o) => o.kind === kind)
  if (offer) void bench().applyConstraint(offer)
}

/** Export the selected parts, or every part when none is selected (what the
 *  server's export takes: `exportSceneAs` sends the selection). */
async function exportAs(format: string): Promise<void> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selected = useSceneStore.getState().selectedIds.size
  addLine(`Exporting ${selected > 0 ? 'the selected parts' : 'every part'} as ${format}.`, 'system')
  setProcessing(true)
  try {
    const result = await exportSceneAs(format)
    addLine(result.ok ? (result.filename ? `Exported as ${result.filename}.` : 'Export ready.') : `Export failed: ${result.error ?? 'unknown error'}`, 'system')
  } finally {
    setProcessing(false)
  }
}

/** Frame the selected parts. */
function focusSelected(): void {
  const state = useSceneStore.getState()
  const { cameraRef, sceneRef } = state
  if (!cameraRef || !sceneRef || state.selectedIds.size === 0) return
  const box = new THREE.Box3()
  for (const id of state.selectedIds) {
    sceneRef.traverse((child) => {
      if (child.userData?.cadObjectId === id && child instanceof THREE.Mesh) box.union(new THREE.Box3().setFromObject(child))
    })
  }
  if (box.isEmpty()) return
  const center = new THREE.Vector3()
  box.getCenter(center)
  const size = new THREE.Vector3()
  box.getSize(size)
  const maxDim = Math.max(size.x, size.y, size.z, 1)
  const camera = cameraRef as THREE.PerspectiveCamera
  const fov = camera.fov * (Math.PI / 180)
  const dist = (maxDim / (2 * Math.tan(fov / 2))) * 1.5
  const direction = new THREE.Vector3()
  camera.getWorldDirection(direction)
  camera.position.copy(center).sub(direction.multiplyScalar(dist))
  camera.lookAt(center)
  camera.updateProjectionMatrix()
  // The canvas renders on demand; a camera moved outside React asks for the
  // frame that shows it.
  invalidate()
}

const scene = () => useSceneStore.getState()

/** The view bar's display modes, in its order: Visual style steps to the
 *  next, as the view bar's own buttons set them. */
const DISPLAY_ORDER: readonly DisplayMode[] = ['edges', 'shaded', 'sketch']
function nextVisualStyle(): void {
  const s = scene()
  const now = displayModeOf({ edges: s.edgeSettings.visible, sketch: s.sketchStyle })
  const next = displayModeSettings(DISPLAY_ORDER[(DISPLAY_ORDER.indexOf(now) + 1) % DISPLAY_ORDER.length])
  s.setEdgeSettings({ visible: next.edges })
  s.setSketchStyle(next.sketch)
}

/** A tool that cannot run here: its availability rule always gives the
 *  reason (`NOT_YET`, or where the tool is), and `runCommand` shows that
 *  reason before it would get here. */
const neverRuns: Run = () => undefined

/** Move and rotate act on parts: the pick mode goes to Part with them. */
function transformTool(tool: 'select' | 'translate' | 'rotate'): void {
  if (scene().selectionMode !== 'object') scene().setSelectionMode('object')
  scene().setActiveTool(tool)
}

/** The size each primitive is made at (mm); the agent and the tool panel
 *  give their own. */
const PRIMITIVE_SIZE: Record<(typeof PRIMITIVES)[number][0], Record<string, number>> = {
  box: { width: 10, height: 10, depth: 10 },
  cylinder: { radius: 5, height: 10 },
  sphere: { radius: 5 },
  cone: { radius: 5, height: 10 },
  torus: { major_radius: 8, minor_radius: 2 },
}

const RUNS: Record<CommandId, Run> = {
  ...(Object.fromEntries(SKETCH_DRAW.map(([tool]) => [`sketch.draw.${tool}`, () => bench().setTool(tool)])) as Record<`sketch.draw.${(typeof SKETCH_DRAW)[number][0]}`, Run>),
  ...(Object.fromEntries(SKETCH_MODIFY.map(([tool]) => [`sketch.modify.${tool}`, () => bench().setTool(tool)])) as Record<`sketch.modify.${(typeof SKETCH_MODIFY)[number][0]}`, Run>),
  ...(Object.fromEntries(SKETCH_CONSTRAINTS.map(([kind]) => [`sketch.constrain.${kind.toLowerCase()}`, () => constrain(kind)])) as Record<`sketch.constrain.${Lowercase<SketchConstraint>}`, Run>),
  'sketch.fix': () => {
    const sel = bench().selection
    if (sel.length === 1 && 'Point' in sel[0]) void bench().fixPoint(sel[0].Point)
  },
  'sketch.dimension': () => bench().setTool('dimension'),
  'sketch.offset': () => bench().setAction('offset'),
  'sketch.linear-pattern': () => bench().setAction('linear-pattern'),
  'sketch.select': () => bench().setTool('select'),
  'sketch.delete': () => bench().deleteSelection(),
  'sketch.construction': () => bench().toggleConstruction(),
  'sketch.undo': () => bench().undo(),
  'sketch.end-chain': () => bench().endChain(),
  // Esc steps back one level: an open value field, then a bar action, then
  // the tool and the selection (the bench's own escape).
  'sketch.escape': () => {
    const b = bench()
    if (b.editing) b.setEditing(null)
    else if (b.action) b.setAction(null)
    else b.escape()
  },
  'sketch.finish': () => bench().complete(),
  'sketch.cancel': () => bench().close(),

  'palette.open': () => useCommandPaletteStore.getState().toggle(),
  ...(Object.fromEntries(WORKSPACES.map((w) => [`workspace.${w.id}`, () => useDocModeStore.getState().setMode(w.id)])) as Record<`workspace.${(typeof WORKSPACES)[number]['id']}`, Run>),

  'file.new': async () => {
    if (!(await confirmNewDocument())) return
    await runNewProject(newDocument, (line) => useBlackboardStore.getState().addLine(line, 'system'))
  },
  'file.import-step': () => {
    // The import drop zone lives on the part viewport: leave the Drawing
    // workspace first, and give the viewport a beat to mount -- well inside
    // the browser's window for opening the file picker.
    if (useDocModeStore.getState().mode === 'drawing') useDocModeStore.getState().setMode('part')
    window.setTimeout(() => window.dispatchEvent(new Event('roshera:open-step-import')), 150)
  },
  ...(Object.fromEntries(EXPORTS.map((fmt) => [`file.export.${fmt.toLowerCase()}`, () => exportAs(fmt)])) as Record<`file.export.${Lowercase<(typeof EXPORTS)[number]>}`, Run>),
  'file.delete-all-parts': () => deleteAllParts(),
  'file.demos': () => void (window.location.hash = '#/demos'),

  'edit.undo': () => timelineAction('undo'),
  'edit.redo': () => timelineAction('redo'),
  'edit.delete': () => deleteSelectedParts(),
  'edit.select-all': () => {
    for (const id of scene().objectOrder) scene().selectObject(id, true)
  },
  // Esc peels one layer, as SolidCraft's does: an open tool first, then
  // the selection.
  'edit.deselect': () => {
    if (escapeStep({ toolOpen: useToolStore.getState().id !== null }) === 'close-tool') {
      closeTool()
      return
    }
    scene().deselectAll()
    scene().setActiveTool('select')
  },

  ...(Object.fromEntries(VIEWS.map(([v]) => [`view.${v}`, () => scene().setCameraPreset(v)])) as Record<`view.${(typeof VIEWS)[number][0]}`, Run>),
  'view.focus': () => focusSelected(),
  'view.grid': () => scene().setGridSettings({ visible: !scene().gridSettings.visible }),

  ...(Object.fromEntries(PICKS.map(([mode, label]) => [`pick.${label.toLowerCase()}`, () => scene().setSelectionMode(mode)])) as Record<`pick.${Lowercase<(typeof PICKS)[number][1]>}`, Run>),

  'tool.select': () => transformTool('select'),
  'tool.move': () => transformTool('translate'),
  'tool.rotate': () => transformTool('rotate'),
  'tool.apply': () => commitTool(),
  'tool.transform-space': () => scene().setTransformSpace(scene().transformSpace === 'world' ? 'local' : 'world'),
  // New sketch asks for its plane: a plane chosen or a flat face picked
  // starts it (lib/tools 'new-sketch').
  'sketch.new': () => openTool('new-sketch'),
  'model.extrude': () => openTool('extrude'),
  'model.press-pull': () => openTool('press-pull'),
  ...(Object.fromEntries(PRIMITIVES.map(([kind]) => [`create.${kind}`, () => sendDirectGeometry(kind, PRIMITIVE_SIZE[kind])])) as Record<`create.${(typeof PRIMITIVES)[number][0]}`, Run>),
  'model.fillet': () => openTool('fillet'),
  'model.fillet-variable': () => openTool('fillet-variable'),
  'model.fillet-linear': () => openTool('fillet-linear'),
  // Three stations, the middle one larger: a recognisable start to edit.
  'model.fillet-stations': () => openTool('fillet-stations', { r1: '3' }),
  'model.chamfer': () => openTool('chamfer'),
  'model.shell': () => openTool('shell'),
  'boolean.union': () => sendDirectBoolean('union'),
  'boolean.subtract': () => sendDirectBoolean('difference'),
  'boolean.intersect': () => sendDirectBoolean('intersection'),
  // Each opens its tool panel (lib/tools/tools.ts): its values typed, its
  // part picked before or after, OK applies.
  'pattern.circular': () => openTool('pattern-circular'),
  'pattern.linear': () => openTool('pattern-linear'),
  'pattern.mirror': () => openTool('mirror'),
  'inspect.measure': () => sendDirectMeasureFaces(),
  'inspect.section': () => toggleSectionViewWithFeedback(),
  'inspect.dimensions': () => {
    const [id] = Array.from(scene().selectedIds)
    if (id) scene().toggleDimensions(id)
  },
  'inspect.distance': () => sendDirectMeasureDistance(),
  'inspect.mass': () => sendDirectMassProperties(),
  'inspect.interference': () => sendDirectInterference(),

  'view.fit': () => scene().setPendingFrameObject(FRAME_FIT),
  'view.visual-style': () => nextVisualStyle(),
  // The checks SolidCraft lists under Inspect are the DFM workspace's.
  ...(Object.fromEntries(DFM_CHECKS.map(([id]) => [id, () => useDocModeStore.getState().setMode('dfm')])) as Record<(typeof DFM_CHECKS)[number][0], Run>),
  // Contact is checked through every free motion by the Assembly
  // workspace's Clearance.
  'inspect.check-contact': () => useDocModeStore.getState().setMode('assembly'),
  ...(Object.fromEntries([...NOT_BUILT, ...ELSEWHERE].map(([id]) => [id, neverRuns])) as Record<(typeof NOT_BUILT)[number][0] | (typeof ELSEWHERE)[number][0], Run>),

  // The Drawing workspace: each runs the open sheet's own handler.
  ...(Object.fromEntries(DRAWING_VIEWS.map(([kind]) => [`drawing.view.${kind}`, () => onSheet((h) => h.addView(kind))])) as Record<`drawing.view.${(typeof DRAWING_VIEWS)[number][0]}`, Run>),
  'drawing.view.isometric': () => onSheet((h) => h.addView('isometric')),
  'drawing.view.hidden-lines': () => onSheet((h) => h.toggleHiddenLines()),
  'drawing.view.delete': () => onSheet((h) => h.removeSelectedView()),
  'drawing.sheet.size': () => onSheet((h) => h.openSheetSize()),
  'drawing.sheet.first-angle': () => onSheet((h) => h.setProjection('first')),
  'drawing.sheet.third-angle': () => onSheet((h) => h.setProjection('third')),
  'drawing.sheet.title-block': () => onSheet((h) => h.toggleTitleBlock()),
  'drawing.revision': () => onSheet((h) => {
    if (!useDrawingSheetStore.getState().sheet?.titleBlockOpen) h.toggleTitleBlock()
  }),
  ...(Object.fromEntries(DRAWING_MEASURES.map(([id, mode]) => [id, () => toggleSheetTool({ kind: 'measure', mode })])) as Record<(typeof DRAWING_MEASURES)[number][0], Run>),
  ...(Object.fromEntries(DRAWING_DIMENSIONS.map(([id, mode]) => [id, () => toggleSheetTool({ kind: 'dimension', mode })])) as Record<(typeof DRAWING_DIMENSIONS)[number][0], Run>),
  ...(Object.fromEntries(DRAWING_DIMENSION_EDITS.map(([id, , how]) => [id, () => onSheet((h) => h.hint(how))])) as Record<(typeof DRAWING_DIMENSION_EDITS)[number][0], Run>),
  'drawing.check': () => onSheet((h) => h.check()),
  ...(Object.fromEntries(DRAWING_EXPORTS.map(([fmt]) => [`drawing.export.${fmt}`, () => onSheet((h) => h.download(fmt))])) as Record<`drawing.export.${(typeof DRAWING_EXPORTS)[number][0]}`, Run>),

  'help.getting-started': () => openGuide(),
  'theme.toggle': () => useThemeStore.getState().toggleTheme(),
}

/** What running a command came to: done, or refused with the reason. */
export interface CommandResult {
  ok: boolean
  message: string
}

/** Run a command: refused, with its plain-words reason, when it is
 *  unavailable; otherwise run. A refusal a person met is shown on screen
 *  (the action flash); the agent gets it back. */
export async function runCommand(id: CommandId, origin: 'person' | 'agent' = 'person'): Promise<CommandResult> {
  const entry: CatalogEntry | undefined = CATALOG.find((c) => c.id === id)
  if (!entry) return { ok: false, message: `No command "${id}"` }
  const reason = availability(entry, appState())
  if (reason) {
    if (origin === 'person') useActionErrorStore.getState().flash(`${entry.label}: ${reason}`)
    return { ok: false, message: reason }
  }
  await RUNS[id]()
  return { ok: true, message: entry.label }
}
