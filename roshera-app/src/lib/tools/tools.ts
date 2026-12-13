/**
 * The modelling tools, each defined once (step 1 of the parity build order,
 * 2026-12-12; studied in SolidCraft 0.62, `.scratch-solidcraft/study.md`
 * steps 12-16): its fields, what it needs picked, a preview and a commit.
 * The panel (`components/tools/ToolPanel`), the value box on the model
 * (`components/viewport/ToolValueBox`) and a handle (the face arrow) all
 * edit the same field texts in `stores/tool-store`, and ONE preview loop
 * here previews them -- so a typed 20, a dragged 20 and the panel's 20 are
 * one value, and OK commits exactly what was previewed.
 *
 * Every tool previews through the kernel: the face extrude through its own
 * route, the others through `POST /api/geometry/preview` with the very body
 * their commit sends (`lib/operation-bodies`). A refused preview shows the
 * kernel's reason in the panel -- the reason OK would get.
 */

import { readValues, type FieldDef, type Values } from '@/lib/tools/fields'
import { commitFaceExtrude, faceExtrudeBody, previewFaceExtrude, type PreviewMesh } from '@/lib/face-extrude'
import {
  cutWith,
  sendDirectChamfer,
  sendDirectCircularPattern,
  sendDirectFillet,
  sendDirectFilletLinear,
  sendDirectFilletStations,
  sendDirectFilletVariable,
  sendDirectLinearPattern,
  sendDirectMirror,
  sendDirectShell,
  type ActionResult,
} from '@/lib/model-actions'
import type { CommandId } from '@/lib/commands/catalog'
import { useExtrudeStore } from '@/stores/extrude-store'
import { useSceneStore, type SelectionMode } from '@/stores/scene-store'
import { useToolStore, type ToolId } from '@/stores/tool-store'
import { csketchApi, type FinishedSketch } from '@/lib/csketch-api'
import { sketchApi } from '@/lib/sketch-api'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { timelineAction } from '@/lib/history'
import { bodies, PREVIEW_OP, type Axis, type Plane } from '@/lib/operation-bodies'
import { previewOperation } from '@/lib/operation-preview'

export interface ToolDef {
  id: ToolId
  title: string
  /** The registry command that opens it (its icon and label). */
  command: CommandId
  /** Its fields -- fixed, or following the picks and the texts (one radius
   *  per picked edge; one row per station). */
  fields: readonly FieldDef[] | ((texts: Readonly<Record<string, string>>) => readonly FieldDef[])
  /** A field holding how many rows a table of fields has (the stations),
   *  which the panel's add and remove buttons change. */
  rows?: { key: string; label: string; min: number; max: number; count: (texts: Readonly<Record<string, string>>) => number }
  /** What is picked, in a few words ("3 edges"). */
  summary?: () => string | null
  /** The field the box on the model types into, if the tool has one. */
  main?: string
  /** What to pick before it can run, in plain words; null once picked. */
  needs: () => string | null
  /** The result of these values, drawn as a ghost; absent when the kernel
   *  has no preview for the tool yet. */
  preview?: (values: Values, signal: AbortSignal) => Promise<PreviewMesh | null>
  commit: (values: Values) => Promise<ActionResult>
  /** Where the box on the model sits, in world mm. */
  anchor?: (values: Values) => [number, number, number] | null
  /** Choosing one of its options runs it at once (New sketch: a plane). */
  startsOnChoice?: boolean
  /** It runs by itself as soon as this holds (New sketch: a face picked). */
  autoCommit?: () => boolean
  /** Called when the tool opens (the pick mode it needs) and closes (the
   *  pick mode it found, back). */
  onOpen?: () => void
  onClose?: () => void
}

/** A tool's fields for the texts it has now. */
export function fieldsOf(def: ToolDef, texts: Readonly<Record<string, string>>): readonly FieldDef[] {
  return typeof def.fields === 'function' ? def.fields(texts) : def.fields
}

// ── Edges ───────────────────────────────────────────────────────────────

interface PickedEdge {
  index: number
  /** The edge as a polyline, world mm: x, y, z, x, y, z, ... */
  polyline?: readonly number[]
}

/** The edges picked on the one selected part, in pick order. */
export function pickedEdges(): PickedEdge[] {
  const scene = useSceneStore.getState()
  const ids = Array.from(scene.selectedIds)
  if (ids.length !== 1) return []
  return scene.subElementSelections.filter((s) => s.type === 'edge' && s.objectId === ids[0]).map((s) => ({ index: s.index, polyline: s.polyline }))
}

const needsEdges = () =>
  useSceneStore.getState().selectedIds.size !== 1 || pickedEdges().length === 0 ? 'Pick one or more edges of one part (Shift-click for more)' : null

const edgeSummary = () => {
  const n = pickedEdges().length
  return n === 0 ? null : `${n} edge${n === 1 ? '' : 's'} picked`
}

/** The middle of the first picked edge: where a radius box sits. */
const edgeMiddle = (): [number, number, number] | null => {
  const flat = pickedEdges()[0]?.polyline
  if (!flat || flat.length < 3) return null
  const i = Math.floor(flat.length / 3 / 2) * 3
  return [flat[i], flat[i + 1], flat[i + 2]]
}

/** Edge tools pick edges: the tool turns Edge picking on, and gives back
 *  the pick mode it found when it closes. */
let priorPick: SelectionMode | null = null
const pickMode = (mode: SelectionMode) => () => {
  const scene = useSceneStore.getState()
  priorPick = scene.selectionMode
  if (scene.selectionMode !== mode) scene.setSelectionMode(mode)
}
const pickEdges = pickMode('edge')
const restorePick = () => {
  if (priorPick !== null && useSceneStore.getState().selectionMode !== priorPick) useSceneStore.getState().setSelectionMode(priorPick)
  priorPick = null
}

const edgeTool = { needs: needsEdges, summary: edgeSummary, onOpen: pickEdges, onClose: restorePick }

// ── Sketches ────────────────────────────────────────────────────────────

/** The face picked, if one is. */
const pickedFace = () => useSceneStore.getState().subElementSelections.find((s) => s.type === 'face') ?? null

/** Start a sketch on a standard plane, the camera turned to face it. */
const VIEW_OF: Record<string, string> = { xy: 'top', xz: 'front', yz: 'right' }

/** The finished sketches, as the server last listed them (Extrude reads
 *  them when it opens). */
let finished: FinishedSketch[] = []

const sketchLabel = (s: FinishedSketch, i: number) => s.name ?? `Sketch ${i + 1}`

/** Read the finished sketches; pick the newest one nothing is built from
 *  yet, else the newest (SolidCraft picks the only one by itself). */
async function loadSketches(): Promise<void> {
  const { sketches } = await csketchApi.sketches()
  finished = sketches
  if (useToolStore.getState().id !== 'extrude') return
  const open = [...sketches].reverse().find((s) => s.profiles > 0 && s.used_by.length === 0) ?? sketches.at(-1)
  setToolText('sketch', open ? String(open.sequence) : '')
}

const chosenSketch = (v: Values | Readonly<Record<string, string>>) => finished.find((s) => String(s.sequence) === String(v.sketch)) ?? null

/** Extrude's signed distance: along the sketch plane's normal, or against it. */
const sketchDistance = (v: Values) => (v.direction === 'reverse' ? -1 : 1) * Number(v.distance)

/** The picked edges' ids, in pick order, as the fillet and chamfer bodies take them. */
const edgeIds = () => pickedEdges().map((e) => e.index)

/** Station rows as (station, radius) samples. */
const samplesOf = (v: Values): [number, number][] => {
  const out: [number, number][] = []
  for (let i = 0; `s${i}` in v; i++) out.push([Number(v[`s${i}`]), Number(v[`r${i}`])])
  return out
}

/** The stations of a stations fillet: how many rows. */
const stationRows = (texts: Readonly<Record<string, string>>) => {
  const n = Math.round(Number(texts.rows))
  return Number.isFinite(n) && n >= 1 ? Math.min(n, 12) : 3
}

const AXES = [
  ['x', 'X'],
  ['y', 'Y'],
  ['z', 'Z'],
] as const

const onePart = () => (useSceneStore.getState().selectedIds.size === 1 ? null : 'Select one part')

/** The one selected part's id (the kernel's object uuid). */
const thePart = (): string => {
  const [object] = Array.from(useSceneStore.getState().selectedIds)
  if (!object) throw new Error('no part selected')
  return object
}

/** The signed distance along the face's normal: Out adds, In cuts. */
const signed = (v: Values) => (v.direction === 'in' ? -1 : 1) * Number(v.distance)

const extrudeBody = (v: Values) => {
  const t = useExtrudeStore.getState().target
  if (!t) throw new Error('no face picked')
  return faceExtrudeBody(t.objectId, t.faceId, signed(v), t.axis)
}

export const TOOLS: Record<ToolId, ToolDef> = {
  'new-sketch': {
    id: 'new-sketch',
    title: 'New sketch',
    command: 'sketch.new',
    fields: [{ key: 'plane', label: 'Plane', kind: 'choice', initial: 'xy', options: [['xy', 'XY'], ['xz', 'XZ'], ['yz', 'YZ']] }],
    // A plane chosen, or a flat face picked, starts the sketch at once (as
    // SolidCraft's: the pick starts it, no OK).
    startsOnChoice: true,
    autoCommit: () => pickedFace() !== null,
    summary: () => 'Choose a plane, or click a flat face of a part',
    needs: () => null,
    // Face picking while it is open; the pick mode it found comes back.
    onOpen: pickMode('face'),
    onClose: restorePick,
    commit: async (v) => {
      const face = pickedFace()
      const scene = useSceneStore.getState()
      if (face) {
        const plane = await sketchApi.planeFromFace(face.objectId, face.index)
        if (typeof plane !== 'string') {
          const [u, w] = [plane.u_axis, plane.v_axis]
          const normal: [number, number, number] = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]
          scene.setCameraView({ direction: normal, up: w })
        }
        await useSketchBench.getState().open(plane, face.objectId)
      } else {
        scene.setCameraPreset(VIEW_OF[String(v.plane)] ?? 'top')
        await useSketchBench.getState().open(v.plane as 'xy' | 'xz' | 'yz')
      }
      const error = useSketchBench.getState().error
      return error ? { ok: false, reason: error } : { ok: true }
    },
  },
  extrude: {
    id: 'extrude',
    title: 'Extrude',
    command: 'model.extrude',
    // A finished sketch's outline, pulled into a solid (SolidCraft's Extrude
    // after Finish Sketch). A face is pushed or pulled by Press pull.
    fields: () => [
      {
        key: 'sketch',
        label: 'Sketch',
        kind: 'choice',
        initial: '',
        options: finished.filter((s) => s.profiles > 0).map((s) => [String(s.sequence), sketchLabel(s, finished.indexOf(s))] as const),
      },
      { key: 'direction', label: 'Direction', kind: 'choice', initial: 'out', options: [['out', 'Normal'], ['reverse', 'Reverse']] },
      { key: 'distance', label: 'Distance', kind: 'length', initial: 10 },
      { key: 'operation', label: 'Make', kind: 'choice', initial: 'new', options: [['new', 'New body'], ['cut', 'Cut']] },
    ],
    main: 'distance',
    summary: () => {
      const s = chosenSketch(useToolStore.getState().texts)
      if (!s) return null
      return s.used_by.length ? `${sketchLabel(s, finished.indexOf(s))} -- already built from` : `${sketchLabel(s, finished.indexOf(s))} -- ${s.profiles} outline${s.profiles === 1 ? '' : 's'}`
    },
    needs: () => {
      if (!finished.some((s) => s.profiles > 0)) return 'Finish a sketch with a closed outline first (New sketch)'
      if (useToolStore.getState().texts.operation === 'cut' && useSceneStore.getState().selectedIds.size !== 1) return 'Select the part to cut'
      return null
    },
    preview: (v, signal) => previewOperation(PREVIEW_OP.sketchExtrude, bodies.sketchExtrude(Number(v.sketch), sketchDistance(v)), signal),
    commit: async (v) => {
      const made = await csketchApi.extrudeSketch(bodies.sketchExtrude(Number(v.sketch), sketchDistance(v)))
      if (v.operation !== 'cut') return { ok: true }
      const cutter = made.object?.id
      if (!cutter) return { ok: false, reason: 'the extrude made no body to cut with' }
      const [target] = Array.from(useSceneStore.getState().selectedIds)
      const r = await cutWith(target, cutter)
      if (!r.ok) {
        // Take the tool body back out: a refused cut leaves no stray solid.
        await timelineAction('undo').catch(() => false)
      }
      return r
    },
    onOpen: () => {
      void loadSketches()
    },
  },
  fillet: {
    id: 'fillet',
    title: 'Fillet',
    command: 'model.fillet',
    fields: [{ key: 'radius', label: 'Radius', kind: 'length', initial: 2 }],
    main: 'radius',
    ...edgeTool,
    preview: (v, signal) => previewOperation(PREVIEW_OP.fillet, bodies.fillet(thePart(), edgeIds(), Number(v.radius)), signal),
    commit: (v) => sendDirectFillet(Number(v.radius)),
    anchor: edgeMiddle,
  },
  'fillet-variable': {
    id: 'fillet-variable',
    title: 'Fillet, a radius per edge',
    command: 'model.fillet-variable',
    fields: () => pickedEdges().map((e, i) => ({ key: `r${e.index}`, label: `Edge ${i + 1}`, kind: 'length' as const, initial: 2 })),
    ...edgeTool,
    preview: (v, signal) =>
      previewOperation(PREVIEW_OP.fillet, bodies.filletVariable(thePart(), edgeIds(), pickedEdges().map((e) => Number(v[`r${e.index}`]))), signal),
    commit: (v) => sendDirectFilletVariable(pickedEdges().map((e) => Number(v[`r${e.index}`]))),
  },
  'fillet-linear': {
    id: 'fillet-linear',
    title: 'Fillet, one radius to another',
    command: 'model.fillet-linear',
    fields: [
      { key: 'start', label: 'Start', kind: 'length', initial: 2 },
      { key: 'end', label: 'End', kind: 'length', initial: 3 },
    ],
    ...edgeTool,
    preview: (v, signal) => previewOperation(PREVIEW_OP.fillet, bodies.filletLinear(thePart(), edgeIds(), Number(v.start), Number(v.end)), signal),
    commit: (v) => sendDirectFilletLinear(Number(v.start), Number(v.end)),
  },
  'fillet-stations': {
    id: 'fillet-stations',
    title: 'Fillet, radii along the edge',
    command: 'model.fillet-stations',
    // Each row: where along the edge (0 its start, 1 its end) and the radius there.
    fields: (texts) => {
      const n = stationRows(texts)
      const out: FieldDef[] = []
      for (let i = 0; i < n; i++) {
        out.push({ key: `s${i}`, label: `Station ${i + 1}`, kind: 'ratio', initial: n > 1 ? Number((i / (n - 1)).toFixed(3)) : 0 })
        out.push({ key: `r${i}`, label: `Radius ${i + 1}`, kind: 'length', initial: 2 })
      }
      return out
    },
    rows: { key: 'rows', label: 'station', min: 1, max: 12, count: stationRows },
    ...edgeTool,
    preview: (v, signal) => previewOperation(PREVIEW_OP.fillet, bodies.filletStations(thePart(), edgeIds(), samplesOf(v)), signal),
    commit: (v) => sendDirectFilletStations(samplesOf(v)),
  },
  chamfer: {
    id: 'chamfer',
    title: 'Chamfer',
    command: 'model.chamfer',
    fields: [{ key: 'distance', label: 'Distance', kind: 'length', initial: 1 }],
    main: 'distance',
    ...edgeTool,
    preview: (v, signal) => previewOperation(PREVIEW_OP.chamfer, bodies.chamfer(thePart(), edgeIds(), Number(v.distance)), signal),
    commit: (v) => sendDirectChamfer(Number(v.distance)),
    anchor: edgeMiddle,
  },
  shell: {
    id: 'shell',
    title: 'Shell',
    command: 'model.shell',
    fields: [{ key: 'thickness', label: 'Thickness', kind: 'length', initial: 1 }],
    needs: onePart,
    preview: (v, signal) => previewOperation(PREVIEW_OP.shell, bodies.shell(thePart(), Number(v.thickness)), signal),
    commit: (v) => sendDirectShell(Number(v.thickness)),
  },
  'press-pull': {
    id: 'press-pull',
    title: 'Press pull',
    command: 'model.press-pull',
    fields: [
      { key: 'direction', label: 'Direction', kind: 'choice', initial: 'out', options: [['out', 'Out · add'], ['in', 'In · cut']] },
      { key: 'distance', label: 'Distance', kind: 'length', initial: 5 },
    ],
    main: 'distance',
    needs: () => (useExtrudeStore.getState().target ? null : 'Pick a face on the part to push or pull'),
    preview: (v, signal) => previewFaceExtrude(extrudeBody(v), signal),
    commit: (v) => commitFaceExtrude(extrudeBody(v)),
    anchor: (v) => {
      const t = useExtrudeStore.getState().target
      if (!t) return null
      const s = signed(v)
      const d = Number.isFinite(s) ? s : 0
      return [t.origin[0] + t.axis[0] * d, t.origin[1] + t.axis[1] * d, t.origin[2] + t.axis[2] * d]
    },
    onOpen: () => useSceneStore.getState().setSelectionMode('face'),
  },
  mirror: {
    id: 'mirror',
    title: 'Mirror',
    command: 'pattern.mirror',
    fields: [{ key: 'plane', label: 'Plane', kind: 'choice', initial: 'xy', options: [['xy', 'XY'], ['yz', 'YZ'], ['xz', 'XZ']] }],
    needs: onePart,
    preview: (v, signal) => previewOperation(PREVIEW_OP.mirror, bodies.mirror(thePart(), v.plane as Plane), signal),
    commit: (v) => sendDirectMirror(v.plane as Plane),
  },
  'pattern-linear': {
    id: 'pattern-linear',
    title: 'Linear pattern',
    command: 'pattern.linear',
    fields: [
      { key: 'axis', label: 'Along', kind: 'choice', initial: 'x', options: AXES },
      { key: 'spacing', label: 'Spacing', kind: 'length', initial: 15 },
      { key: 'count', label: 'Count', kind: 'count', initial: 3, min: 2, max: 100 },
    ],
    main: 'spacing',
    needs: onePart,
    preview: (v, signal) => previewOperation(PREVIEW_OP.linearPattern, bodies.linearPattern(thePart(), v.axis as Axis, Number(v.spacing), Number(v.count)), signal),
    commit: (v) => sendDirectLinearPattern(v.axis as Axis, Number(v.spacing), Number(v.count)),
  },
  'pattern-circular': {
    id: 'pattern-circular',
    title: 'Circular pattern',
    command: 'pattern.circular',
    fields: [
      { key: 'axis', label: 'Around', kind: 'choice', initial: 'z', options: AXES },
      { key: 'count', label: 'Count', kind: 'count', initial: 6, min: 2, max: 360 },
      { key: 'angle', label: 'Angle', kind: 'angle', initial: 360, min: 1, max: 360 },
    ],
    main: 'count',
    needs: onePart,
    preview: (v, signal) =>
      previewOperation(PREVIEW_OP.circularPattern, bodies.circularPattern(thePart(), v.axis as Axis, Number(v.count), (Number(v.angle) * Math.PI) / 180), signal),
    commit: (v) => sendDirectCircularPattern(v.axis as Axis, Number(v.count), (Number(v.angle) * Math.PI) / 180),
  },
}

// ── The one preview loop ────────────────────────────────────────────────

/** Wait this long after the last change before asking for a preview. */
const PREVIEW_DELAY_MS = 120
let timer: ReturnType<typeof setTimeout> | null = null
let inflight: AbortController | null = null
let seq = 0

function stopPreview(): void {
  if (timer) clearTimeout(timer)
  timer = null
  inflight?.abort()
  inflight = null
  seq++
}

/** Preview the open tool's current values, after a short pause; a newer
 *  change wins and an answer for an older one is dropped. */
export function schedulePreview(): void {
  stopPreview()
  const store = useToolStore.getState()
  const def = store.id ? TOOLS[store.id] : null
  if (!def?.preview) return
  const read = readValues(fieldsOf(def, store.texts), store.texts)
  if (!('values' in read) || def.needs() !== null) {
    store.setPreview(null)
    store.setStatus('idle')
    return
  }
  const mine = ++seq
  timer = setTimeout(async () => {
    timer = null
    const controller = new AbortController()
    inflight = controller
    useToolStore.getState().setStatus('previewing')
    try {
      const mesh = await def.preview!(read.values, controller.signal)
      if (mine !== seq) return
      useToolStore.getState().setPreview(mesh)
      useToolStore.getState().setStatus(mesh ? 'idle' : 'no-shape', null)
    } catch (err) {
      if (mine !== seq || (err as { name?: string })?.name === 'AbortError') return
      // Refused: no ghost, and the kernel's reason -- the one OK would get.
      useToolStore.getState().setPreview(null)
      useToolStore.getState().setStatus('idle', err instanceof Error ? err.message : String(err))
    }
  }, PREVIEW_DELAY_MS)
}

// ── Open, edit, commit, close ───────────────────────────────────────────

/** Open a tool with its fields at their initial values (`texts` overrides
 *  some, e.g. the distance a drag already set). */
export function openTool(id: ToolId, texts: Record<string, string> = {}): void {
  stopPreview()
  closeTool()
  const def = TOOLS[id]
  const initial = Object.fromEntries(fieldsOf(def, texts).map((f) => [f.key, String(f.initial)]))
  useToolStore.getState().start(id, { ...initial, ...texts })
  def.onOpen?.()
  schedulePreview()
}

/** Set one field's text -- from the panel, the box on the model or a handle. */
export function setToolText(key: string, text: string): void {
  useToolStore.getState().setText(key, text)
  schedulePreview()
}

export function closeTool(): void {
  stopPreview()
  const id = useToolStore.getState().id
  if (id) TOOLS[id].onClose?.()
  useToolStore.getState().end()
}

/** Why OK is off now, or null when it can run. */
export function commitBlocker(): string | null {
  const s = useToolStore.getState()
  if (!s.id) return 'No tool is open'
  const def = TOOLS[s.id]
  const needs = def.needs()
  if (needs) return needs
  const read = readValues(fieldsOf(def, s.texts), s.texts)
  if (!('values' in read)) return read.reason
  if (s.status === 'committing') return 'Applying…'
  // The preview runs the commit's own plan: what it refused, OK would too.
  if (s.error) return s.error
  return null
}

/** Run the open tool with its values. It closes when the kernel accepts;
 *  it stays open with the kernel's reason when refused. */
export async function commitTool(): Promise<void> {
  const s = useToolStore.getState()
  if (!s.id || commitBlocker() !== null) return
  const def = TOOLS[s.id]
  const read = readValues(fieldsOf(def, s.texts), s.texts)
  if (!('values' in read)) return
  const epoch = s.epoch
  stopPreview()
  s.setStatus('committing', null)
  let result: ActionResult
  try {
    result = await def.commit(read.values)
  } catch (err) {
    result = { ok: false, reason: err instanceof Error ? err.message : String(err) }
  }
  if (useToolStore.getState().epoch !== epoch) return
  if (result.ok) closeTool()
  else useToolStore.getState().setStatus('idle', result.reason)
}
