/**
 * The sketch workbench (Varun 2026-11-14: "the sketching is severely
 * underworked ... there are no buttons that show up for sketching, for
 * editing, for trimming, for mirror ...").
 *
 * One open constraint sketch (`/api/csketch`): its plane, the active tool,
 * the clicks so far, what is selected, and what the server says the sketch
 * holds. A tool's clicks become a plan (`lib/sketch-bench.planShape`) that is
 * DRAWN AT ONCE as a ghost and sent in order; the server's sketch replaces
 * the ghost when it lands -- a click never waits on the network to show.
 *
 * The cursor lives in its own tiny store (`useBenchCursor`) so a mouse move
 * re-renders only the rubber band, never the sketch or the toolbar.
 */

import { create } from 'zustand'
import { HISTORY_CHANGED_EVENT, timelineAction } from '@/lib/history'
import { onDocumentChange } from '@/lib/document-scope'
import { useSceneStore, type CameraProjection } from '@/stores/scene-store'
import {
  csketchApi,
  type Constraint,
  type CSketchPlane,
  type CSketchSummary,
  type DimensionalConstraint,
  type DofReport,
  type EntityRef,
} from '@/lib/csketch-api'
import {
  extendBoundary,
  isCorner,
  nearerEnd,
  planShape,
  applyTyped,
  originPointOf,
  typeableSizes,
  typingStart,
  typedKey,
  parseTyped,
  typedDimensions,
  type TypedSizes,
  type LiveSize,
  sameRef,
  TOOL_CLICKS,
  type ConstraintOffer,
  type DimensionOffer,
  type BenchTool,
  type Click,
  type PlanOp,
  type SnapKind,
  type Vec2,
  dragHeldBackNote,
  latestWins,
  sketchViewOf,
} from '@/lib/sketch-bench'

const API_BASE = `${(import.meta as { env?: { VITE_API_URL?: string } }).env?.VITE_API_URL ?? ''}/api`

/** What Finish does: keep the sketch (SolidCraft's Finish Sketch), or keep
 *  it and build from it at once. */
export type FinishOp = 'sketch' | 'extrude' | 'cut' | 'revolve'

/** Sizes the Modify tools use (shown and edited in the bar). */
export interface ModifyOptions {
  fillet: number
  chamfer: number
  offset: number
  linCount: number
  linDx: number
  linDy: number
  circCount: number
  /** Total angle the circular pattern spans, degrees (360 = all round). */
  circAngle: number
}

interface BenchState {
  /** The open sketch's server id; null when no sketch is open. */
  sketchId: string | null
  plane: CSketchPlane
  /** The part the sketch was started on (a face), the default Cut target. */
  onPart: string | null
  tool: BenchTool
  clicks: Click[]
  /** Sides for the polygon tool. */
  sides: number
  /** Grid step in mm (0 = off). */
  grid: number
  summary: CSketchSummary | null
  dof: DofReport | null
  selection: EntityRef[]
  /** Drawn at once while the server builds it. */
  ghost: PlanOp[]
  busy: boolean
  /** The last refusal, in the server's words. */
  error: string | null
  /** What each commit created, newest last (Ctrl+Z inside the sketch). */
  history: EntityRef[][]
  finish: { op: FinishOp; distance: number; angle: number }
  /** The sketch's constraints (glyphs and dimensions on the sketch). */
  constraints: Constraint[]
  /** A constraint picked on the sketch (Delete removes it). */
  selectedConstraint: string | null
  opts: ModifyOptions
  setOpts: (o: Partial<ModifyOptions>) => void
  /** A selection action waiting for its sizes in the bar. */
  action: 'offset' | 'linear-pattern' | null
  setAction: (a: 'offset' | 'linear-pattern' | null) => void
  /** A Modify tool's click: what it hit, and where. */
  pick: (at: Vec2, ref: EntityRef | null, pointId?: string) => Promise<void>
  applyConstraint: (offer: ConstraintOffer) => Promise<void>
  /** Pin a point where it is (its X and Y held): how a sketch stops sliding. */
  fixPoint: (pointId: string) => Promise<void>
  /** Pick the sketch's origin (dimension / select tools): its point at 0,0,
   *  made and fixed there the first time. "A vertical line 10 mm from 0,0"
   *  is then the origin and the line, dimensioned. */
  pickOrigin: (additive: boolean) => Promise<void>
  addDimension: (offer: DimensionOffer, value: number) => Promise<void>
  editDimension: (cid: string, value: number) => Promise<void>
  selectConstraint: (cid: string | null) => void
  /** A placed dimension being changed in the bar. */
  editing: { id: string; kind: string; value: number; unit: 'mm' | 'deg' } | null
  setEditing: (e: { id: string; kind: string; value: number; unit: 'mm' | 'deg' } | null) => void
  offsetSelection: () => Promise<void>
  linearPatternSelection: () => Promise<void>
  dragPoint: (pointId: string, to: Vec2) => Promise<void>
  /** A point dragged with the button still down: the solver follows the
   *  cursor and the sketch redraws from each answer. */
  dragMove: (pointId: string, to: Vec2) => void
  /** The button let go: the last move lands (its refusal, if any, shown)
   *  once the moves on the wire have settled. */
  dragEnd: (pointId: string, to: Vec2) => Promise<void>

  open: (plane: CSketchPlane, onPart?: string | null) => Promise<void>
  /** The feature whose sketch is open for editing; null for a new sketch. */
  editOf: { targetSequence: number; feature: string } | null
  /** Reopen a feature's sketch (its steps) to edit it; refusals land in
   *  `error` -- the caller shows them. Resolves false when refused. */
  editFeatureSketch: (sequences: number[], feature: string) => Promise<{ ok: true } | { ok: false; reason: string }>
  close: () => void
  setTool: (tool: BenchTool) => void
  setSides: (n: number) => void
  setGrid: (g: number) => void
  setFinish: (f: Partial<BenchState['finish']>) => void
  /** A click of the drawing tool; `typed` sizes, when the click was placed
   *  by them, stay on the shape as dimensions. */
  click: (c: Click, typed?: TypedSizes) => void
  /** Enter in a typed size: place the next point where the typed sizes put
   *  it (the cursor gives the direction). */
  placeTyped: () => void
  /** Enter / double-click: end a line chain or place a spline. */
  endChain: () => void
  /** Esc: drop the clicks in progress, else the tool, else the selection. */
  escape: () => void
  select: (ref: EntityRef | null, additive: boolean) => void
  deleteSelection: () => Promise<void>
  toggleConstruction: () => Promise<void>
  undo: () => Promise<void>
  /** Turn the sketch into a feature; true when it landed. */
  complete: () => Promise<boolean>
  refresh: () => Promise<void>
}

/** The cursor, snapped -- its own store so mouse moves stay cheap. */
export const useBenchCursor = create<{
  at: (Click & { kind: SnapKind }) | null
  /** The grid step the cursor snaps to now (it follows the zoom); 0 = off. */
  step: number
  set: (at: (Click & { kind: SnapKind }) | null) => void
  setStep: (step: number) => void
}>((set) => ({ at: null, step: 0, set: (at) => set({ at }), setStep: (step) => set({ step }) }))

/** Sizes typed while a shape is drawn (Varun 2026-12-14: "the dimensions
 *  are editable even while drawing"): the locked ones, and the one being
 *  typed. Cleared when the shape is placed or the tool changes. */
export const useTypedSizes = create<{
  typed: TypedSizes
  /** The size being typed, and its text so far. */
  active: LiveSize['key'] | null
  text: string
  start: (key: LiveSize['key'], text: string) => void
  setText: (text: string) => void
  lock: (key: LiveSize['key'], value: number) => void
  stop: () => void
  clear: () => void
}>((set) => ({
  typed: {},
  active: null,
  text: '',
  start: (active, text) => set({ active, text }),
  setText: (text) => set({ text }),
  lock: (key, value) => set((s) => ({ typed: { ...s.typed, [key]: value } })),
  stop: () => set({ active: null, text: '' }),
  clear: () => set({ typed: {}, active: null, text: '' }),
}))

/** Shortest gap between a live drag's frames (ms): smooth to the eye, and
 *  a rate the server's drag budget is sized for. */
const DRAG_FRAME_MS = 40

const message = (e: unknown) => (e instanceof Error ? e.message : String(e))

/** Build a plan in ONE request (all or nothing); returns what it created,
 *  and its key -> id map. */
async function runPlan(id: string, plan: PlanOp[]): Promise<{ created: EntityRef[]; ids: Map<string, string> }> {
  const r = await csketchApi.build(id, plan)
  return { created: r.created, ids: new Map(Object.entries(r.ids)) }
}

export const useSketchBench = create<BenchState>((set, get) => {
  /** Re-read the sketch and its freedom count. */
  const refresh = async () => {
    const id = get().sketchId
    if (!id) return
    const [summary, dof, constraints] = await Promise.all([
      csketchApi.get(id),
      csketchApi.dof(id).catch(() => null),
      csketchApi.listConstraints(id).catch(() => [] as Constraint[]),
    ])
    if (get().sketchId === id) set({ summary, dof, constraints, ghost: [] })
  }

  /** Build a plan: drawn at once, then sent; the server's sketch replaces it. */
  const commit = async (plan: PlanOp[]): Promise<Map<string, string> | null> => {
    const id = get().sketchId
    if (!id || plan.length === 0) return null
    set((s) => ({ ghost: [...s.ghost, ...plan], busy: true, error: null }))
    try {
      // Built and solved in one request.
      const { created, ids } = await runPlan(id, plan)
      set((s) => ({ history: [...s.history, created] }))
      return ids
    } catch (e) {
      set({ error: message(e) })
      return null
    } finally {
      set({ busy: false })
      await refresh().catch((e) => set({ error: message(e) }))
    }
  }

  /** A live drag's frames: one on the wire, newest cursor next, at most
   *  one per DRAG_FRAME_MS (25 a second); each
   *  redraws the sketch from the server's answer. */
  let liveDrag: ReturnType<typeof latestWins<{ pointId: string; to: Vec2 }>> | null = null
  const dragFrame = async ({ pointId, to }: { pointId: string; to: Vec2 }) => {
    const id = get().sketchId
    if (!id) return
    const { summary } = await csketchApi.drag(id, {
      entity: { Point: pointId },
      target: { kind: 'point', params: { x: to[0], y: to[1] } },
      with_summary: true,
    })
    if (summary && get().sketchId === id) set({ summary })
  }

  /** Run one sketch op: busy, refusal in the server's words, then re-read. */
  const op = async (fn: (id: string) => Promise<unknown>) => {
    const id = get().sketchId
    if (!id) return
    set({ busy: true, error: null })
    try {
      await fn(id)
    } catch (e) {
      set({ error: message(e) })
    } finally {
      set({ busy: false })
      await refresh().catch((e) => set({ error: message(e) }))
    }
  }

  /** A dimension as the solver takes it (a line's length is the distance
   *  between its two end points; angles go in radians). */
  const dimensional = (offer: DimensionOffer, value: number): { d: DimensionalConstraint; entities: EntityRef[] } => {
    const s = get().summary
    if (offer.kind === 'Length' && s) {
      const lid = (offer.entities[0] as { Line: string }).Line
      const ends = s.lines.find((l) => l.id === lid)?.endpoints
      if (ends) return { d: { Distance: value }, entities: [{ Point: ends[0] }, { Point: ends[1] }] }
      return { d: { Length: value }, entities: offer.entities }
    }
    if (offer.kind === 'Angle') return { d: { Angle: (value * Math.PI) / 180 }, entities: offer.entities }
    if (offer.kind === 'Diameter') return { d: { Diameter: value }, entities: offer.entities }
    if (offer.kind === 'Radius') return { d: { Radius: value }, entities: offer.entities }
    return { d: { Distance: value }, entities: offer.entities }
  }

  return {
    constraints: [],
    selectedConstraint: null,
    opts: { fillet: 2, chamfer: 1, offset: 2, linCount: 3, linDx: 10, linDy: 0, circCount: 6, circAngle: 360 },
    setOpts: (o) => set((s) => ({ opts: { ...s.opts, ...o } })),
    action: null,
    setAction: (action) => set({ action, error: null }),

    pick: async (at, ref, pointId) => {
      const { tool, summary, selection, opts } = get()
      if (!summary) return
      const lineId = ref && 'Line' in ref ? ref.Line : null
      switch (tool) {
        case 'trim':
          if (!ref || 'Point' in ref) return set({ error: 'click the piece of a line, arc or circle to cut away' })
          return op((id) => csketchApi.trimAt(id, ref, at))
        case 'extend': {
          if (!lineId) return set({ error: 'click near the end of a line to extend it' })
          const end = nearerEnd(lineId, at, summary)
          const boundary = end && extendBoundary(lineId, end, summary)
          if (!end || !boundary) return set({ error: 'nothing lies ahead of that end to extend to' })
          return op((id) => csketchApi.extend(id, { entity: { Line: lineId }, end, boundary }))
        }
        case 'fillet':
        case 'chamfer': {
          // A corner point, or the line end nearest the click.
          let corner = ref && 'Point' in ref ? ref.Point : null
          if (!corner && lineId) {
            const l = summary.lines.find((x) => x.id === lineId)
            const end = nearerEnd(lineId, at, summary)
            if (l?.endpoints && end) corner = end === 'start' ? l.endpoints[0] : l.endpoints[1]
          }
          if (!corner || !isCorner(corner, summary)) {
            return set({ error: 'click a corner -- a point where exactly two lines meet' })
          }
          const size = tool === 'fillet' ? opts.fillet : opts.chamfer
          return op((id) => (tool === 'fillet' ? csketchApi.fillet(id, corner, size) : csketchApi.chamfer(id, corner, size)))
        }
        case 'mirror': {
          if (!lineId) return set({ error: 'click the line to mirror about' })
          const what = selection.filter((r) => !sameRef(r, { Line: lineId }))
          if (what.length === 0) return set({ error: 'select what to mirror first, then click the mirror line' })
          return op(async (id) => {
            // The mirror line becomes a centre line, as in every CAD sketcher.
            const axis = summary.lines.find((l) => l.id === lineId)
            if (axis && !axis.is_construction) await csketchApi.setConstruction(id, { Line: lineId }, true)
            await csketchApi.mirror(id, { entities: what, axis: lineId })
            set({ selection: [] })
          })
        }
        case 'circular-pattern': {
          if (selection.length === 0) return set({ error: 'select what to pattern first, then click the centre' })
          const n = Math.max(2, Math.round(opts.circCount))
          const full = Math.abs(opts.circAngle - 360) < 1e-9
          const step = ((full ? 360 / n : opts.circAngle / (n - 1)) * Math.PI) / 180
          return op(async (id) => {
            await csketchApi.circularPattern(id, {
              entities: selection,
              ...(pointId ? { center: pointId } : { center_position: at }),
              count: n,
              angle_step: step,
            })
            set({ selection: [] })
          })
        }
      }
    },

    applyConstraint: (offer) =>
      op(async (id) => {
        await csketchApi.addConstraint(id, {
          id: crypto.randomUUID(),
          constraint_type: { Geometric: offer.kind },
          entities: offer.entities,
          priority: 'Required',
          status: 'Satisfied',
          name: null,
        })
        await csketchApi.solve(id)
      }),

    fixPoint: (pointId) =>
      op(async (id) => {
        const p = get().summary?.points.find((x) => x.id === pointId)
        if (!p) throw new Error('that point is not in the sketch')
        for (const d of [{ XCoordinate: p.x }, { YCoordinate: p.y }] as DimensionalConstraint[]) {
          await csketchApi.addConstraint(id, {
            id: crypto.randomUUID(),
            constraint_type: { Dimensional: d },
            entities: [{ Point: pointId }],
            priority: 'Required',
            status: 'Satisfied',
            name: null,
          })
        }
        await csketchApi.solve(id)
        set({ selection: [] })
      }),

    pickOrigin: async (additive) => {
      const summary = get().summary
      if (!summary || !get().sketchId) return
      let pid = originPointOf(summary)
      if (!pid) {
        const ids = await commit([{ op: 'point', key: 'origin', at: [0, 0] }])
        pid = ids?.get('origin') ?? null
        if (!pid) return
        const made = pid
        await op(async (id) => {
          for (const d of [{ XCoordinate: 0 }, { YCoordinate: 0 }] as DimensionalConstraint[]) {
            await csketchApi.addConstraint(id, {
              id: crypto.randomUUID(),
              constraint_type: { Dimensional: d },
              entities: [{ Point: made }],
              priority: 'Required',
              status: 'Satisfied',
              name: null,
            })
          }
          await csketchApi.solve(id)
        })
      }
      get().select({ Point: pid }, additive)
    },

    addDimension: (offer, value) =>
      op(async (id) => {
        const { d, entities } = dimensional(offer, value)
        const cid = crypto.randomUUID()
        await csketchApi.addConstraint(id, {
          id: cid,
          constraint_type: { Dimensional: d },
          entities,
          priority: 'Required',
          status: 'Satisfied',
          name: null,
        })
        const report = await csketchApi.solve(id)
        // A dimension the sketch cannot meet is taken back, with the reason.
        const st = (report as { status?: { kind?: string } }).status?.kind
        if (st === 'over_constrained' || st === 'not_converged' || st === 'unstable') {
          await csketchApi.deleteConstraint(id, cid)
          await csketchApi.solve(id).catch(() => null)
          throw new Error('that dimension fights the sketch (over-defined): it was not added')
        }
        set({ selection: [] })
      }),

    editDimension: (cid, value) => op((id) => csketchApi.updateConstraintValue(id, cid, value)),

    selectConstraint: (cid) => set({ selectedConstraint: cid }),
    editing: null,
    setEditing: (editing) => set({ editing, error: null }),

    offsetSelection: () =>
      op(async (id) => {
        const { selection, opts } = get()
        for (const r of selection) await csketchApi.offset(id, { entity: r, distance: opts.offset })
        set({ selection: [] })
      }),

    linearPatternSelection: () =>
      op(async (id) => {
        const { selection, opts } = get()
        await csketchApi.linearPattern(id, {
          entities: selection,
          count: Math.max(2, Math.round(opts.linCount)),
          dx: opts.linDx,
          dy: opts.linDy,
        })
        set({ selection: [] })
      }),

    dragPoint: (pointId, to) =>
      op(async (id) => {
        const report = await csketchApi.drag(id, { entity: { Point: pointId }, target: { kind: 'point', params: { x: to[0], y: to[1] } } })
        const note = dragHeldBackNote(report)
        if (note) throw new Error(note)
      }),

    dragMove: (pointId, to) => {
      liveDrag ??= latestWins(dragFrame, DRAG_FRAME_MS)
      liveDrag.push({ pointId, to })
    },

    dragEnd: async (pointId, to) => {
      const frames = liveDrag
      liveDrag = null
      if (frames) await frames.settle()
      await get().dragPoint(pointId, to)
    },

    sketchId: null,
    plane: 'xy',
    onPart: null,
    tool: 'line',
    clicks: [],
    sides: 6,
    grid: 1,
    summary: null,
    dof: null,
    selection: [],
    ghost: [],
    busy: false,
    error: null,
    history: [],
    finish: { op: 'sketch', distance: 10, angle: 360 },

    editOf: null,

    editFeatureSketch: async (sequences, feature) => {
      try {
        const r = await fetch(`${API_BASE}/timeline/sketch/reopen`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ sequences }),
        })
        const body = (await r.json().catch(() => ({}))) as {
          csketch_id?: string
          target_sequence?: number
          plane?: CSketchPlane
          distance?: number
          reason?: string
        }
        if (!r.ok || !body.csketch_id || body.target_sequence === undefined) {
          return { ok: false, reason: body.reason ?? `HTTP ${r.status}` }
        }
        set({
          sketchId: body.csketch_id,
          plane: body.plane ?? 'xy',
          onPart: null,
          editOf: { targetSequence: body.target_sequence, feature },
          tool: 'select',
          clicks: [],
          selection: [],
          ghost: [],
          history: [],
          summary: null,
          dof: null,
          error: null,
          finish: { op: 'extrude', distance: body.distance ?? 10, angle: 360 },
        })
        await refresh()
        return { ok: true }
      } catch (e) {
        return { ok: false, reason: message(e) }
      }
    },

    open: async (plane, onPart = null) => {
      set({ busy: true, error: null, editOf: null })
      try {
        const { id } = await csketchApi.create()
        set({
          sketchId: id,
          plane,
          onPart,
          tool: 'line',
          clicks: [],
          selection: [],
          ghost: [],
          history: [],
          summary: null,
          dof: null,
          finish: { op: 'sketch', distance: 10, angle: 360 },
        })
        await refresh()
      } catch (e) {
        set({ error: message(e) })
      } finally {
        set({ busy: false })
      }
    },

    close: () => {
      useBenchCursor.getState().set(null)
      set({
        sketchId: null,
        summary: null,
        dof: null,
        clicks: [],
        selection: [],
        ghost: [],
        history: [],
        error: null,
        constraints: [],
        selectedConstraint: null,
        editOf: null,
      })
    },

    // Mirror and circular pattern act on the selection: keep it.
    setTool: (tool) =>
      set((s) => ({
        tool,
        clicks: [],
        error: null,
        selection: tool === 'mirror' || tool === 'circular-pattern' || tool === 'dimension' || tool === 'select' ? s.selection : [],
      })),
    setSides: (n) => set({ sides: Math.max(3, Math.min(64, Math.round(n))) }),
    setGrid: (g) => set({ grid: Math.max(0, g) }),
    setFinish: (f) => set((s) => ({ finish: { ...s.finish, ...f } })),

    click: (c, typed) => {
      const { tool, clicks, sides } = get()
      if (tool === 'select') return
      const next = [...clicks, c]
      const need = TOOL_CLICKS[tool]
      // Typed sizes stay on the shape as dimensions once it exists.
      const keepTyped = (plan: PlanOp[], ids: Map<string, string> | null) => {
        if (!typed || !ids) return
        const dims = typedDimensions(tool, plan, typed)
        void (async () => {
          for (const d of dims) {
            const key = 'Line' in d.ref ? d.ref.Line : d.ref.Circle
            const id = ids.get(key)
            if (!id) continue
            const entity: EntityRef = 'Line' in d.ref ? { Line: id } : { Circle: id }
            await get().addDimension({ kind: d.kind, entities: [entity], value: d.value, unit: 'mm' }, d.value)
          }
        })()
      }
      if (tool === 'line' && next.length === 2) {
        // A line chain: each click ends one line and starts the next ON
        // the point it just made, so the chain stays joined.
        const plan = planShape('line', next)
        const endKey = [...plan].reverse().find((o) => o.op === 'point')?.key
        const end = plan.find((o) => o.op === 'point' && o.key === endKey)
        const endAt: Vec2 = end && end.op === 'point' ? end.at : c.at
        set({ clicks: [{ at: endAt, pointId: c.pointId }] })
        void commit(plan).then((ids) => {
          keepTyped(plan, ids)
          // Continue from the real point id once it exists.
          if (ids && endKey && !c.pointId) {
            const pid = ids.get(endKey)
            const cur = get().clicks
            if (pid && cur.length === 1 && cur[0].at === endAt) set({ clicks: [{ at: endAt, pointId: pid }] })
          }
        })
        return
      }
      if (need === 'chain' || next.length < need) {
        set({ clicks: next })
        return
      }
      set({ clicks: [] })
      const plan = planShape(tool, next, { sides })
      void commit(plan).then((ids) => keepTyped(plan, ids))
    },

    placeTyped: () => {
      const { tool, clicks } = get()
      const cursor = useBenchCursor.getState().at
      if (!cursor || clicks.length === 0) return
      const { typed } = useTypedSizes.getState()
      get().click(applyTyped(tool, clicks, cursor.at, typed), typed)
    },

    endChain: () => {
      const { tool, clicks } = get()
      if (tool === 'spline' && clicks.length >= 2) void commit(planShape('spline', clicks))
      set({ clicks: [] })
    },

    escape: () => {
      const { clicks, tool, selection } = get()
      if (clicks.length > 0) set({ clicks: [] })
      else if (tool !== 'select') set({ tool: 'select' })
      else if (selection.length > 0) set({ selection: [] })
    },

    select: (ref, additive) => {
      if (!ref) {
        if (!additive) set({ selection: [] })
        return
      }
      const sel = get().selection
      const has = sel.some((r) => sameRef(r, ref))
      if (additive) set({ selection: has ? sel.filter((r) => !sameRef(r, ref)) : [...sel, ref] })
      else set({ selection: [ref] })
    },

    deleteSelection: async () => {
      const { sketchId, selection, selectedConstraint } = get()
      if (sketchId && selectedConstraint) {
        set({ selectedConstraint: null })
        return op((id) => csketchApi.deleteConstraint(id, selectedConstraint))
      }
      if (!sketchId || selection.length === 0) return
      set({ busy: true, error: null })
      try {
        const summary = await csketchApi.deleteEntities(sketchId, selection)
        set({ summary, selection: [] })
        await refresh()
      } catch (e) {
        set({ error: message(e) })
      } finally {
        set({ busy: false })
      }
    },

    toggleConstruction: async () => {
      const { sketchId, selection, summary } = get()
      if (!sketchId || !summary || selection.length === 0) return
      const isCon = (r: EntityRef): boolean => {
        const [k, id] = Object.entries(r)[0]
        const list = (
          {
            Point: summary.points,
            Line: summary.lines,
            Arc: summary.arcs,
            Circle: summary.circles,
            Rectangle: summary.rectangles,
            Ellipse: summary.ellipses,
            Spline: summary.splines,
            Polyline: summary.polylines,
          } as Record<string, { id: string; is_construction: boolean }[]>
        )[k]
        return list?.find((e) => e.id === id)?.is_construction ?? false
      }
      // All become construction unless all already are.
      const to = !selection.every(isCon)
      set({ busy: true, error: null })
      try {
        for (const r of selection) await csketchApi.setConstruction(sketchId, r, to)
        await refresh()
      } catch (e) {
        set({ error: message(e) })
      } finally {
        set({ busy: false })
      }
    },

    undo: async () => {
      const { sketchId, history, clicks } = get()
      if (clicks.length > 0) {
        set({ clicks: [] })
        return
      }
      const last = history[history.length - 1]
      if (!sketchId || !last) return
      set({ history: history.slice(0, -1), busy: true, error: null })
      try {
        // Curves first; their own points go with them unless shared.
        const curves = last.filter((r) => !('Point' in r))
        const points = last.filter((r) => 'Point' in r)
        const present = (r: EntityRef) => {
          const s = get().summary
          if (!s) return false
          const [k, id] = Object.entries(r)[0]
          if (k === 'Point') return s.points.some((p) => p.id === id)
          return true
        }
        const targets = curves.length > 0 ? curves : points.filter(present)
        if (targets.length > 0) await csketchApi.deleteEntities(sketchId, targets)
        await refresh()
      } catch (e) {
        set({ error: message(e) })
      } finally {
        set({ busy: false })
      }
    },

    complete: async () => {
      const { sketchId, plane, finish, selection, summary, onPart, editOf } = get()
      if (!sketchId) return false
      set({ busy: true, error: null })
      try {
        if (editOf) {
          // An edited sketch goes back to its feature; what is built on it follows.
          const r = await fetch(`${API_BASE}/timeline/resketch`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ target_sequence: editOf.targetSequence, csketch_id: sketchId }),
          })
          if (!r.ok) {
            const body = (await r.json().catch(() => ({}))) as { reason?: string }
            throw new Error(body.reason ?? `the sketch was not applied (HTTP ${r.status})`)
          }
          get().close()
          window.dispatchEvent(new CustomEvent(HISTORY_CHANGED_EVENT, { detail: { action: 'resketch' } }))
          return true
        }
        // Finish keeps the sketch as its own step of the history (SolidCraft's
        // Finish Sketch); a build chosen here is made FROM that step, so
        // editing the sketch later re-applies to it.
        const { sequence } = await csketchApi.finish(sketchId, { plane })
        if (finish.op === 'revolve') {
          // The axis is a selected line (usually a centre line).
          const axisRef = selection.find((r) => 'Line' in r)
          const axis = axisRef && summary?.lines.find((l) => 'Line' in axisRef && l.id === axisRef.Line)
          if (!axis || !('Segment' in axis.geometry)) {
            throw new Error('select the line to revolve about first (a centre line works best)')
          }
          const { start, end } = axis.geometry.Segment
          await csketchApi.revolve(sketchId, {
            axis_origin: [start.x, start.y],
            axis_direction: [end.x - start.x, end.y - start.y],
            angle: (finish.angle * Math.PI) / 180,
            plane,
            from_sketch: sequence,
          })
        } else if (finish.op === 'extrude' || finish.op === 'cut') {
          const made = await csketchApi.extrude(sketchId, {
            distance: finish.op === 'cut' ? -Math.abs(finish.distance) : finish.distance,
            plane,
            from_sketch: sequence,
          })
          if (finish.op === 'cut') {
            const cutter = made.object?.id
            const target = onPart
            if (!cutter || !target) throw new Error('nothing to cut: start the sketch on a face of the part')
            const r = await fetch(`${API_BASE}/geometry/boolean`, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json' },
              body: JSON.stringify({ operation: 'difference', object_a: target, object_b: cutter }),
            })
            if (!r.ok) {
              const body = (await r.json().catch(() => ({}))) as { error?: string; message?: string }
              // Take the tool body back out: a failed cut leaves no stray
              // solid and no step in the history.
              await timelineAction('undo').catch(() => false)
              throw new Error(body.message ?? body.error ?? `cut refused (HTTP ${r.status})`)
            }
          }
        }
        window.dispatchEvent(new CustomEvent(HISTORY_CHANGED_EVENT, { detail: { action: 'sketch' } }))
        get().close()
        return true
      } catch (e) {
        set({ error: message(e) })
        return false
      } finally {
        set({ busy: false })
      }
    },

    refresh,
  }
})

// Another document: the sketch open in the tool belongs to the document it
// was opened in (the server drops it on a switch), so the tool closes rather
// than keep editing a sketch every call about would refuse (sketch audit
// 2026-12-14, item 18: reads 400, Apply 422 after a switch).
onDocumentChange((_documentId, entry) => {
  if (entry === 'switched' && useSketchBench.getState().sketchId) useSketchBench.getState().close()
})

// A sketch is looked at straight on (Varun 2026-12-14: "why do I see the 3rd
// dimension when I am looking at a 2d plane?"): opening one -- New sketch or
// a finished one reopened -- turns the view orthographic and faces its
// plane; closing gives back the projection the person had.
let projectionBefore: CameraProjection | null = null
useSketchBench.subscribe((now, before) => {
  const scene = useSceneStore.getState()
  if (now.sketchId && !before.sketchId) {
    projectionBefore = scene.cameraProjection
    scene.setCameraProjection('orthographic')
    const view = sketchViewOf(now.plane)
    if ('preset' in view) scene.setCameraPreset(view.preset)
    else scene.setCameraView(view)
  } else if (!now.sketchId && before.sketchId && projectionBefore) {
    scene.setCameraProjection(projectionBefore)
    projectionBefore = null
  }
})

// A new click or another tool starts a new shape: its typed sizes go.
useSketchBench.subscribe((now, before) => {
  if (now.clicks !== before.clicks || now.tool !== before.tool || now.sketchId !== before.sketchId) {
    const t = useTypedSizes.getState()
    if (t.active !== null || Object.keys(t.typed).length > 0) t.clear()
  }
})

/** The key dispatcher's question (`lib/shortcuts`): does this key start
 *  typing a size of the shape being drawn? If so it has started, and the key
 *  is not a shortcut. */
export function startTypingSize(e: KeyboardEvent): boolean {
  const { sketchId, tool, clicks } = useSketchBench.getState()
  if (!sketchId) return false
  const t = useTypedSizes.getState()
  // A size is open but its box does not have the focus (yet): the key is
  // still the size's.
  if (t.active !== null) return typeSizeKey(e.key, e.shiftKey)
  const start = typingStart(e, typeableSizes(tool, clicks.length), t.typed)
  if (!start) return false
  t.start(start.key, start.text)
  return true
}

/** A key while a size is open (`lib/sketch-bench` typedKey), from the size's
 *  box or from the dispatcher: true when it was the size's. */
export function typeSizeKey(key: string, shift: boolean): boolean {
  const t = useTypedSizes.getState()
  const active = t.active
  if (active === null) return false
  const act = typedKey(key, t.text, shift)
  if (!act) return false
  if (act.kind === 'text') {
    t.setText(act.text)
    return true
  }
  if (act.kind === 'stop') {
    t.stop()
    return true
  }
  const v = parseTyped(active, t.text)
  // Not a size: stay on it (the box shows it red).
  if (v === null && t.text.trim() !== '') return true
  if (v !== null) t.lock(active, v)
  if (act.kind === 'next') {
    const { tool, clicks } = useSketchBench.getState()
    const keys = typeableSizes(tool, clicks.length)
    const next = keys[(keys.indexOf(active) + (act.back ? keys.length - 1 : 1)) % keys.length]
    const held = useTypedSizes.getState().typed[next]
    t.start(next, held !== undefined ? String(held) : '')
    return true
  }
  t.stop()
  useSketchBench.getState().placeTyped()
  return true
}
