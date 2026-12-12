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
 * A tool with no preview says so in its panel; it never draws a guess.
 */

import { readValues, type FieldDef, type Values } from '@/lib/tools/fields'
import { commitFaceExtrude, faceExtrudeBody, previewFaceExtrude, type PreviewMesh } from '@/lib/face-extrude'
import { sendDirectCircularPattern, sendDirectLinearPattern, sendDirectMirror, type ActionResult } from '@/lib/model-actions'
import type { CommandId } from '@/lib/commands/catalog'
import { useExtrudeStore } from '@/stores/extrude-store'
import { useSceneStore } from '@/stores/scene-store'
import { useToolStore, type ToolId } from '@/stores/tool-store'

export interface ToolDef {
  id: ToolId
  title: string
  /** The registry command that opens it (its icon and label). */
  command: CommandId
  fields: readonly FieldDef[]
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
  /** Called when the tool opens (pick mode it needs). */
  onOpen?: () => void
}

const AXES = [
  ['x', 'X'],
  ['y', 'Y'],
  ['z', 'Z'],
] as const

const onePart = () => (useSceneStore.getState().selectedIds.size === 1 ? null : 'Select one part')

/** The signed distance along the face's normal: Out adds, In cuts. */
const signed = (v: Values) => (v.direction === 'in' ? -1 : 1) * Number(v.distance)

const extrudeBody = (v: Values) => {
  const t = useExtrudeStore.getState().target
  if (!t) throw new Error('no face picked')
  return faceExtrudeBody(t.objectId, t.faceId, signed(v), t.axis)
}

export const TOOLS: Record<ToolId, ToolDef> = {
  extrude: {
    id: 'extrude',
    title: 'Extrude',
    command: 'model.extrude',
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
      const d = signed(v)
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
    commit: (v) => sendDirectMirror(v.plane as 'xy' | 'yz' | 'xz'),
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
    commit: (v) => sendDirectLinearPattern(v.axis as 'x' | 'y' | 'z', Number(v.spacing), Number(v.count)),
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
    commit: (v) => sendDirectCircularPattern(v.axis as 'x' | 'y' | 'z', Number(v.count), (Number(v.angle) * Math.PI) / 180),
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
  const read = readValues(def.fields, store.texts)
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
      useToolStore.getState().setStatus(mesh ? 'idle' : 'no-shape')
    } catch (err) {
      if (mine !== seq || (err as { name?: string })?.name === 'AbortError') return
      useToolStore.getState().setStatus('idle', err instanceof Error ? err.message : String(err))
    }
  }, PREVIEW_DELAY_MS)
}

// ── Open, edit, commit, close ───────────────────────────────────────────

/** Open a tool with its fields at their initial values (`texts` overrides
 *  some, e.g. the distance a drag already set). */
export function openTool(id: ToolId, texts: Record<string, string> = {}): void {
  stopPreview()
  const def = TOOLS[id]
  const initial = Object.fromEntries(def.fields.map((f) => [f.key, String(f.initial)]))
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
  useToolStore.getState().end()
}

/** Why OK is off now, or null when it can run. */
export function commitBlocker(): string | null {
  const s = useToolStore.getState()
  if (!s.id) return 'No tool is open'
  const def = TOOLS[s.id]
  const needs = def.needs()
  if (needs) return needs
  const read = readValues(def.fields, s.texts)
  if (!('values' in read)) return read.reason
  if (s.status === 'committing') return 'Applying…'
  return null
}

/** Run the open tool with its values. It closes when the kernel accepts;
 *  it stays open with the kernel's reason when refused. */
export async function commitTool(): Promise<void> {
  const s = useToolStore.getState()
  if (!s.id || commitBlocker() !== null) return
  const def = TOOLS[s.id]
  const read = readValues(def.fields, s.texts)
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
