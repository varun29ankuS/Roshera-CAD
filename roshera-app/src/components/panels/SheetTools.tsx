/* eslint-disable react-refresh/only-export-components -- the hook and the card it renders belong together. */
/**
 * Measure and Add dimension on a drawing sheet (Varun 2026-12-15: "nothing
 * for user to measure in drawing, to annotate"). The ribbon's Measure and
 * Dimension tools put one of these in force (`stores/drawing-sheet-store`);
 * while one is, a click on the sheet PICKS -- an end, a centre, a midpoint,
 * an edge or a circle of a view's line work, snapped -- instead of selecting
 * a view or opening a dimension. Dragging still pans.
 *
 * - Measure shows the distance, angle or circle size in the PART's
 *   millimetres (view space: the paper distance divided by the view's
 *   scale), drawn on the sheet as a temporary dimension with a readout;
 *   nothing is recorded. On the paper measures between views in paper
 *   millimetres and says so.
 * - Add dimension turns the picks into the features they are (an edge by its
 *   id, a corner by its faces, a circle by its cylinder face -- asked of the
 *   kernel) and offers the dimensions they make; choosing one sends it to
 *   `POST /api/drawings/{id}/added-dimensions`, where the kernel measures and
 *   places it. One history step; a refusal is shown in the kernel's words.
 *
 * Esc clears the picks; Esc again puts the tool down. The geometry is
 * `lib/sheet-measure` (tested); this file is the wiring.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { X } from '@/components/ui/icons'
import { addDrawingDimension, faceSurfaceType, type Drawing } from '@/lib/drawings-api'
import { sheetPointMm } from '@/lib/sheet-cursor'
import {
  choicesFor,
  dimensionChoices,
  formatMeasurement,
  measure,
  nextPicks,
  pickOnSheet,
  picksNeeded,
  viewGeometry,
  viewToSheet,
  type DimensionChoice,
  type Measurement,
  type SheetPick,
  type SheetTool,
  type Vec,
  type ViewGeometry,
} from '@/lib/sheet-measure'
import { useDrawingSheetStore } from '@/stores/drawing-sheet-store'

/** How near (screen px) a click must be to take a thing. */
const SNAP_PX = 9

const TOOL_TITLE: Record<string, string> = {
  'measure:any': 'Measure',
  'measure:distance': 'Measure distance',
  'measure:angle': 'Measure angle',
  'measure:radius': 'Measure radius and diameter',
  'measure:paper': 'Measure on the paper',
  'dimension:smart': 'Add dimension',
  'dimension:round': 'Diameter or radius dimension',
  'dimension:angle': 'Angle dimension',
  'dimension:hole': 'Hole callout',
}

/** What to pick next, in a drafter's words. */
function prompt(tool: SheetTool, picks: number): string {
  if (tool.kind === 'measure') {
    if (tool.mode === 'radius') return 'Click a circle.'
    if (tool.mode === 'angle') return picks === 0 ? 'Click the first line.' : 'Click the second line.'
    if (tool.mode === 'paper') return picks === 0 ? 'Click a point, edge or circle in any view.' : 'Click the second, in this view or another.'
    return picks === 0 ? 'Click an end, a centre, an edge or a circle of a view.' : 'Click the second thing, in the same view.'
  }
  if (tool.mode === 'round') return 'Click a circle.'
  if (tool.mode === 'hole') return "Click a hole's circle."
  if (tool.mode === 'angle') return picks === 0 ? 'Click the first edge.' : 'Click the second edge.'
  return picks === 0 ? 'Click an edge, a corner or a circle of a view.' : 'Click the second, in the same view.'
}

const samePickish = (a: SheetPick | null, b: SheetPick | null) => JSON.stringify(a) === JSON.stringify(b)

/** A circle pick still waiting for the kernel to say which face is its cylinder. */
const awaitingAxis = (p: SheetPick) => (p.kind === 'circle' || (p.kind === 'point' && p.circleFaces)) && p.axisFace === undefined

interface ToolState {
  key: string | null
  picks: SheetPick[]
  hover: SheetPick | null
  busy: boolean
  refusal: string | null
}

const EMPTY = (key: string | null): ToolState => ({ key, picks: [], hover: null, busy: false, refusal: null })

export interface SheetToolApi {
  /** The tool in force, or null. */
  tool: SheetTool | null
  /** The pointer moved over the canvas (client px). */
  move: (clientX: number, clientY: number) => void
  /** A click on the sheet (not a drag): pick. */
  click: (clientX: number, clientY: number) => void
  /** The pointer left the canvas. */
  leave: () => void
  /** Esc: clear the picks, or put the tool down. */
  escape: () => void
  /** The marks on the sheet, in sheet millimetres (ride the sheet's box). */
  overlay: ReactNode
  /** The readout card. */
  card: ReactNode
}

/**
 * The sheet tool in force on `drawing`. `sheetEl` is the sheet's element (its
 * box on screen); `sheetMm` the paper's size; `displayW` the sheet's width
 * on screen (px), which keeps the marks a constant size on screen.
 * `onAdded` says what an added dimension came to (and re-reads the sheet).
 */
export function useSheetTool({
  drawing,
  sheetEl,
  sheetMm,
  displayW,
  onAdded,
}: {
  drawing: Drawing | null
  sheetEl: HTMLElement | null
  sheetMm: { w: number; h: number }
  displayW: number
  onAdded: (drawingId: string, text: string) => void
}): SheetToolApi {
  const tool = useDrawingSheetStore((s) => s.tool)
  const key = tool && drawing ? `${drawing.id}|${tool.kind}:${tool.mode}` : null
  const [st, setSt] = useState<ToolState>(() => EMPTY(key))
  // Another sheet or another tool starts with nothing picked.
  if (st.key !== key) setSt(EMPTY(key))

  const views: ViewGeometry[] = useMemo(() => (drawing ? drawing.views.map(viewGeometry) : []), [drawing])
  const byId = useMemo(() => new Map(views.map((v) => [v.id, v])), [views])

  /** The paper point (sheet mm, y up) under a client point, and how far
   *  SNAP_PX reaches there in paper mm. */
  const paperAt = useCallback(
    (clientX: number, clientY: number): { p: Vec; tol: number } | null => {
      if (!sheetEl) return null
      const rect = sheetEl.getBoundingClientRect()
      const p = sheetPointMm({ x: clientX, y: clientY }, rect, { widthMm: sheetMm.w, heightMm: sheetMm.h })
      if (!p || rect.width <= 0) return null
      return { p: [p.x, p.y], tol: (SNAP_PX * sheetMm.w) / rect.width }
    },
    [sheetEl, sheetMm.w, sheetMm.h],
  )

  const move = useCallback(
    (clientX: number, clientY: number) => {
      if (!tool) return
      const at = paperAt(clientX, clientY)
      const hover = at ? pickOnSheet(views, at.p, at.tol) : null
      setSt((cur) => (samePickish(cur.hover, hover) ? cur : { ...cur, hover }))
    },
    [tool, paperAt, views],
  )

  const click = useCallback(
    (clientX: number, clientY: number) => {
      if (!tool) return
      const at = paperAt(clientX, clientY)
      const pick = at ? pickOnSheet(views, at.p, at.tol) : null
      if (!pick) return
      setSt((cur) => (cur.busy ? cur : { ...cur, picks: nextPicks(cur.picks, pick, picksNeeded(tool)), refusal: null }))
    },
    [tool, paperAt, views],
  )

  const leave = useCallback(() => setSt((cur) => (cur.hover === null ? cur : { ...cur, hover: null })), [])

  const escape = useCallback(() => {
    if (st.picks.length > 0 || st.refusal) setSt((cur) => ({ ...cur, picks: [], refusal: null }))
    else useDrawingSheetStore.getState().setTool(null)
  }, [st.picks.length, st.refusal])

  // A circle picked for a dimension names its cylinder face: the kernel
  // says which of the rim's faces it is (one cylinder or cone), never a guess.
  const faceKinds = useRef(new Map<number, string | null>())
  const resolving = useRef(false)
  useEffect(() => {
    if (tool?.kind !== 'dimension' || resolving.current) return
    const pending = st.picks.find(awaitingAxis)
    if (!pending) return
    const faces = pending.kind === 'circle' ? pending.faces : pending.kind === 'point' ? (pending.circleFaces ?? []) : []
    const forKey = st.key
    resolving.current = true
    void Promise.all(
      faces.map(async (f) => {
        if (!faceKinds.current.has(f)) faceKinds.current.set(f, await faceSurfaceType(f).catch(() => null))
        return faceKinds.current.get(f) ?? null
      }),
    )
      .then((kinds) => {
        const round = faces.filter((_, i) => kinds[i] === 'cylinder' || kinds[i] === 'cone')
        const axisFace = round.length === 1 ? round[0] : null
        setSt((cur) => (cur.key !== forKey ? cur : { ...cur, picks: cur.picks.map((p) => (p === pending ? ({ ...p, axisFace } as SheetPick) : p)) }))
      })
      .finally(() => {
        resolving.current = false
      })
  }, [tool, st.picks, st.key])

  const result: Measurement | null = useMemo(
    () => (tool?.kind === 'measure' && st.picks.length > 0 ? measure(st.picks[0], st.picks[1] ?? null, byId, tool.mode) : null),
    [tool, st.picks, byId],
  )
  const asking = tool?.kind === 'dimension' && st.picks.some(awaitingAxis)
  const choices = useMemo(() => {
    if (tool?.kind !== 'dimension' || st.picks.length === 0 || asking) return null
    return choicesFor(tool.mode, dimensionChoices(st.picks[0], st.picks[1] ?? null, byId))
  }, [tool, st.picks, byId, asking])

  const add = useCallback(
    async (choice: DimensionChoice) => {
      if (!drawing || st.picks.length === 0) return
      const view = byId.get(st.picks[0].view)
      if (!view) return
      const drawingId = drawing.id
      setSt((cur) => ({ ...cur, busy: true, refusal: null }))
      try {
        const r = await addDrawingDimension(drawingId, view.id, choice.request)
        const made = r.dimensions[0]
        const said = made?.ink ?? made?.label
        onAdded(
          drawingId,
          `Added ${said ?? choice.label} to ${view.name}${said ? ', measured on the part by the kernel' : ''}. Drag it to move it; Ctrl+Z takes it back.${r.warning ? ` ${r.warning}` : ''}`,
        )
        setSt((cur) => ({ ...cur, picks: [], busy: false }))
      } catch (e) {
        setSt((cur) => ({ ...cur, busy: false, refusal: e instanceof Error ? e.message : String(e) }))
      }
    },
    [drawing, st.picks, byId, onAdded],
  )

  // ── Marks on the sheet ───────────────────────────────────────────────
  const H = sheetMm.h
  const mmPerPx = displayW > 0 ? sheetMm.w / displayW : 0.25
  const toSvg = (v: Vec, viewId: string | null): Vec | null => {
    if (viewId === null) return [v[0], H - v[1]]
    const g = byId.get(viewId)
    if (!g) return null
    const s = viewToSheet(v, g)
    return [s[0], H - s[1]]
  }
  const stroke = (px: number) => ({ strokeWidth: px, vectorEffect: 'non-scaling-stroke' as const })
  const pickInk = (p: SheetPick, i: string, strong: boolean) => {
    const colour = strong ? '#d97706' : '#0284c7'
    if (p.kind === 'line') {
      const a = toSvg(p.a, p.view)
      const b = toSvg(p.b, p.view)
      return a && b ? <line key={i} x1={a[0]} y1={a[1]} x2={b[0]} y2={b[1]} stroke={colour} {...stroke(strong ? 3 : 2.5)} strokeLinecap="round" opacity={strong ? 0.9 : 0.75} /> : null
    }
    if (p.kind === 'circle') {
      const c = toSvg(p.c, p.view)
      const g = byId.get(p.view)
      return c && g ? <circle key={i} cx={c[0]} cy={c[1]} r={p.r * g.scale} fill="none" stroke={colour} {...stroke(strong ? 3 : 2.5)} opacity={strong ? 0.9 : 0.75} /> : null
    }
    const c = toSvg(p.at, p.view)
    return c ? (
      <g key={i}>
        <circle cx={c[0]} cy={c[1]} r={5 * mmPerPx} fill={strong ? '#d97706' : 'none'} stroke={colour} {...stroke(2)} />
        {!strong && p.snap !== 'end' && (
          <text x={c[0] + 7 * mmPerPx} y={c[1] - 6 * mmPerPx} fontSize={10 * mmPerPx} fill={colour} fontFamily="ui-sans-serif,system-ui,sans-serif">
            {p.snap === 'mid' ? 'midpoint' : 'centre'}
          </text>
        )}
      </g>
    ) : null
  }
  const label = (at: Vec, text: string) => (
    <text
      x={at[0]}
      y={at[1]}
      fontSize={13 * mmPerPx}
      fontWeight={700}
      fill="#b45309"
      stroke="#fff"
      strokeWidth={4 * mmPerPx}
      paintOrder="stroke"
      textAnchor="middle"
      fontFamily="ui-sans-serif,system-ui,sans-serif"
    >
      {text}
    </text>
  )
  const resultInk = (m: Measurement): ReactNode => {
    const text = formatMeasurement(m).main
    if (m.kind === 'distance') {
      const a = toSvg(m.from, m.view)
      const b = toSvg(m.to, m.view)
      if (!a || !b) return null
      const mid: Vec = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2 - 6 * mmPerPx]
      return (
        <g>
          <line x1={a[0]} y1={a[1]} x2={b[0]} y2={b[1]} stroke="#d97706" {...stroke(2)} strokeDasharray="6 4" />
          <circle cx={a[0]} cy={a[1]} r={3.5 * mmPerPx} fill="#d97706" />
          <circle cx={b[0]} cy={b[1]} r={3.5 * mmPerPx} fill="#d97706" />
          {label(mid, text)}
        </g>
      )
    }
    if (m.kind === 'circle') {
      const c = toSvg(m.c, m.view)
      const g = byId.get(m.view)
      if (!c || !g) return null
      const r = m.r * g.scale
      const rim: Vec = [c[0] + r * Math.SQRT1_2, c[1] - r * Math.SQRT1_2]
      return (
        <g>
          <line x1={c[0]} y1={c[1]} x2={rim[0]} y2={rim[1]} stroke="#d97706" {...stroke(2)} strokeDasharray="6 4" />
          <circle cx={c[0]} cy={c[1]} r={3 * mmPerPx} fill="#d97706" />
          {label([rim[0] + 4 * mmPerPx, rim[1] - 6 * mmPerPx], text)}
        </g>
      )
    }
    if (m.kind === 'angle') {
      const at = m.vertex ? toSvg(m.vertex, m.view) : toSvg([(m.a[0][0] + m.b[0][0]) / 2, (m.a[0][1] + m.b[0][1]) / 2], m.view)
      return at ? label([at[0] + 10 * mmPerPx, at[1] - 10 * mmPerPx], text) : null
    }
    return null
  }

  const overlay: ReactNode = tool ? (
    <svg viewBox={`0 0 ${sheetMm.w} ${H}`} width="100%" height="100%" className="absolute inset-0 overflow-visible" aria-hidden data-sheet-tool={`${tool.kind}:${tool.mode}`}>
      {st.hover && !st.picks.some((p) => samePickish(p, st.hover)) && pickInk(st.hover, 'hover', false)}
      {st.picks.map((p, i) => pickInk(p, `pick-${i}`, true))}
      {result && result.kind !== 'refused' && resultInk(result)}
    </svg>
  ) : null

  // ── The readout ──────────────────────────────────────────────────────
  const close = () => useDrawingSheetStore.getState().setTool(null)
  let body: ReactNode = <p className="text-muted-foreground">{tool ? prompt(tool, st.picks.length) : ''}</p>
  if (tool?.kind === 'measure' && result) {
    const out = formatMeasurement(result)
    const where = result.kind === 'refused' ? null : 'view' in result && result.view ? byId.get(result.view)?.name : null
    body =
      result.kind === 'refused' ? (
        <p role="alert" className="text-amber-700 dark:text-amber-400">{out.main}</p>
      ) : (
        <>
          <div className="font-mono text-base font-semibold text-foreground" data-measure-value>{out.main}</div>
          <div className="font-mono text-[11px] text-muted-foreground">{out.detail}</div>
          {where && <div className="text-[11px] text-muted-foreground">Part millimetres, as seen in {where}; the view&apos;s scale is taken out.</div>}
        </>
      )
  } else if (tool?.kind === 'measure' && st.picks.length === 1) {
    body = <p className="text-muted-foreground">{prompt(tool, 1)}</p>
  }
  if (tool?.kind === 'dimension' && st.picks.length > 0) {
    body = asking ? (
      <p className="text-muted-foreground">Asking the kernel which face of the circle is its cylinder…</p>
    ) : choices && !Array.isArray(choices) ? (
      <p role="alert" className="text-amber-700 dark:text-amber-400">{choices.refused}</p>
    ) : choices && choices.length > 0 ? (
      <>
        <div className="mb-1 text-[11px] text-muted-foreground">Add to {byId.get(st.picks[0].view)?.name}; the kernel measures the part:</div>
        <div className="flex flex-wrap gap-1">
          {choices.map((c) => (
            <button
              key={c.label}
              type="button"
              disabled={st.busy}
              onClick={() => void add(c)}
              className="cad-focus rounded border border-amber-500/50 bg-amber-500/10 px-2 py-1 font-mono text-xs text-foreground hover:bg-amber-500/20 disabled:opacity-50"
            >
              {c.label}
            </button>
          ))}
        </div>
        {st.picks.length === 1 && <div className="mt-1 text-[11px] text-muted-foreground">Or click a second thing to dimension between them.</div>}
      </>
    ) : (
      <p className="text-muted-foreground">{prompt(tool, st.picks.length)}</p>
    )
  }
  const card: ReactNode =
    tool && drawing ? (
      <section
        aria-label={TOOL_TITLE[`${tool.kind}:${tool.mode}`]}
        className="absolute top-14 right-3 z-30 w-80 rounded-md border border-border bg-card p-2.5 text-xs shadow-md"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="mb-1 flex items-center justify-between gap-2">
          <span className="font-medium text-sm">{TOOL_TITLE[`${tool.kind}:${tool.mode}`]}</span>
          <button type="button" aria-label="Put the tool down" onClick={close} className="cad-focus text-muted-foreground hover:text-foreground">
            <X size={14} />
          </button>
        </div>
        {body}
        {st.busy && <p className="mt-1 text-muted-foreground">Adding; the kernel is measuring…</p>}
        {st.refusal && (
          <p role="alert" className="mt-1 rounded border border-destructive/40 bg-destructive/10 p-1.5 text-red-700 dark:text-red-300">
            Not added: {st.refusal}
          </p>
        )}
        <p className="mt-1.5 text-[11px] text-muted-foreground">Esc clears the picks; Esc again puts the tool down. Drag to pan.</p>
      </section>
    ) : null

  return { tool, move, click, leave, escape, overlay, card }
}
