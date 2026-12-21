import { useContext, useMemo, useState, type ReactNode } from 'react'
import * as THREE from 'three'
import { BlackboardSection } from '@/components/panels/BlackboardSection'
import { BoardPreviewContext, type CardActions } from '@/components/panels/cards/card-actions-context'
import { PartMeshContext, type PartMeshResolver } from '@/components/panels/cards/part-mesh-context'
import { groupBlackboardLines } from '@/lib/blackboard-groups'
import { turnsByFirstLine } from '@/lib/blackboard-turns'
import { rowKey } from '@/lib/blackboard-plan'
import { STEP_MARKS, MARK_WORD, type StepMark } from '@/lib/step-marks'
import type { SketchMesh } from '@/lib/concept-renderer'
import type { BlackboardLine } from '@/stores/blackboard-store'
import { OpIcon, StateMark } from '@/components/panels/cards/StateMark'
import { PLATE_TURN_PLAN, PLAN_STAGES, PLATE_TURN_RECORDED, PLATE_TURN_STEPS, type FixtureLine } from './blackboard-turn-fixtures'

/**
 * THE TURN VIEW, WITHOUT A BACKEND (round B1, 2026-12-21)
 * =======================================================
 * One modelling turn drawn by the REAL board components (`BlackboardSection`
 * -> `TurnHeader`, `BlackboardLine`, the typed cards) at the docked width,
 * from fixed lines -- nothing is written to the notebook. Two forms of the
 * same turn: with one step row per operation, and as an older board stored it
 * (records must keep rendering). Then every step status on its own.
 *
 * The part sketch needs the part's mesh, which the viewport holds on the live
 * board. Here there is no kernel, so this page supplies a DEV MESH for part 3:
 * a 120 x 80 x 16 mm plate with R5 corners and four Ø15 through holes, made
 * by three.js's extrude from the outline -- an illustration for this page
 * only, never used on the real board.
 */

const T0 = Date.UTC(2026, 11, 21, 9, 30, 0)
const noop = () => {}

function toLines(fx: readonly FixtureLine[], gapMs: number): BlackboardLine[] {
  return fx.map((l, i) => ({ id: l.id, author: l.author, text: l.text, createdAt: T0 + i * gapMs, updatedAt: T0 + i * gapMs }))
}

/** The dev plate (see the module note). Built once, on first use. */
let devPlate: SketchMesh | null = null
function plateMesh(): SketchMesh {
  if (devPlate) return devPlate
  const W = 60
  const H = 40
  const R = 5
  const shape = new THREE.Shape()
  shape.moveTo(-W + R, -H)
  shape.lineTo(W - R, -H)
  shape.absarc(W - R, -H + R, R, -Math.PI / 2, 0, false)
  shape.lineTo(W, H - R)
  shape.absarc(W - R, H - R, R, 0, Math.PI / 2, false)
  shape.lineTo(-W + R, H)
  shape.absarc(-W + R, H - R, R, Math.PI / 2, Math.PI, false)
  shape.lineTo(-W, -H + R)
  shape.absarc(-W + R, -H + R, R, Math.PI, Math.PI * 1.5, false)
  for (const [x, y] of [[-50, -30], [50, -30], [50, 30], [-50, 30]]) {
    const hole = new THREE.Path()
    hole.absarc(x, y, 7.5, 0, Math.PI * 2, true)
    shape.holes.push(hole)
  }
  const g = new THREE.ExtrudeGeometry(shape, { depth: 16, bevelEnabled: false, curveSegments: 24 })
  const pos = g.getAttribute('position')
  const nrm = g.getAttribute('normal')
  const indices = new Uint32Array(pos.count)
  for (let i = 0; i < pos.count; i++) indices[i] = i
  devPlate = { vertices: new Float32Array(pos.array), normals: new Float32Array(nrm.array), indices }
  g.dispose()
  return devPlate
}

const resolveDevMesh: PartMeshResolver = (partId) => (partId === 3 ? plateMesh() : null)

const STEP_STATUSES_DEMO: FixtureLine[] = [
  { id: 's-1', author: 'user', text: 'Show me every kind of step row.' },
  ...(
    [
      { op: 'extrude', title: 'Extrude boss', value: '20 mm', status: 'done' },
      { op: 'sketch', title: 'Sketch bracket profile', value: 'fully fixed', status: 'done', sequence: 4, detail: 'Finished on the XZ plane; 0 degrees of freedom left.' },
      { op: 'datum', title: 'Datum A on the base face', status: 'done' },
      { op: 'pattern-linear', title: 'Pattern ×5 slots', value: '12 mm pitch', status: 'running' },
      { op: 'subtract', title: 'Subtract pocket', value: '−3 120 mm³', status: 'failed', reason: 'The pocket tool does not touch the body.', detail: 'boolean refused: the operands do not intersect (gap 0.40 mm).' },
      { op: 'chamfer', title: 'Chamfer top edges', value: 'C1', status: 'refused', reason: 'Edge 14 is shorter than the chamfer.' },
      { op: 'measure', title: 'Measure wall at the slot', value: '1.2 mm', status: 'unsure', reason: 'The two faces are not parallel, so no single thickness.' },
      { op: 'mirror', title: 'Mirror about YZ', status: 'unchecked' },
      { op: 'check', title: 'Check closed solid', value: '48 210 mm³', status: 'done' },
    ] as const
  ).map((row, i) => ({ id: `s-${i + 2}`, author: 'agent' as const, text: '```roshera:step\n' + JSON.stringify(row) + '\n```' })),
  {
    id: 's-over',
    author: 'agent',
    text: '```roshera:step\n' + JSON.stringify({ op: 'fillet', title: 'Fillet every outside edge of the mounting plate top', value: 'R5', status: 'done' }) + '\n```',
  },
]

const stepFence = (row: object) => '```roshera:step\n' + JSON.stringify(row) + '\n```'

/**
 * Every mark on one board (round B3): a plan with a planned, a skipped, a
 * replaced and a running step, a certificate and a question, and rows that
 * are done, refused, failed, "have a look" and undone. Undone has no source
 * on a real board yet (a step row does not carry the timeline step an undo
 * reverted), so this fixture sets it on the extrude row by hand to show the
 * look: struck through with the back-arrow.
 */
const MARKS_PLAN = {
  steps: [
    { op: 'box', title: 'Plate block', value: '120 × 80 × 16' },
    { op: 'fillet', title: 'Fillet 4 bore rims', value: 'R6' },
    { op: 'hole', title: 'Hole ×4 counterbored M8', value: 'Ø15 × 8.6' },
    { op: 'fillet', title: 'Fillet 4 corners', value: 'R5' },
    { op: 'pattern-circular', title: 'Pattern 6 around Ø80', value: '6 ×', skip: true },
    { op: 'check', title: 'Check closed solid' },
    { op: 'ask', title: 'Ask clearance class, M8 holes' },
  ],
}
const UNDONE_ROW = { op: 'extrude', title: 'Extrude boss', value: '12 mm', status: 'done' }
const MARKS_LINES: FixtureLine[] = [
  { id: 'm-1', author: 'user', text: 'Show me every mark.' },
  { id: 'm-2', author: 'agent', text: 'Plan: the plate, the rims, the holes, the corners, a check and one question.\n\n```roshera:plan\n' + JSON.stringify(MARKS_PLAN) + '\n```' },
  { id: 'm-3', author: 'agent', text: stepFence({ op: 'box', title: 'Box', value: '120 × 80 × 16', status: 'done', part_id: 3 }) },
  { id: 'm-4', author: 'agent', text: stepFence({ op: 'fillet', title: 'Fillet 4 edges', value: 'R6', status: 'refused', reason: 'Requested radius 6 mm exceeds the local curvature limit at edge 23 (r_max = 4.2 mm).' }) },
  { id: 'm-5', author: 'agent', text: stepFence({ op: 'fillet', title: 'Fillet 4 edges', value: 'R4', status: 'done', part_id: 3 }) },
  { id: 'm-6', author: 'agent', text: stepFence({ op: 'hole', title: 'Hole ×4', value: 'Ø15', status: 'running' }) },
  { id: 'm-7', author: 'agent', text: PLATE_TURN_STEPS[15].text },
  { id: 'm-8', author: 'agent', text: PLATE_TURN_STEPS[17].text },
  { id: 'm-9', author: 'agent', text: 'Rows the plan does not name stay where they were written:' },
  { id: 'm-10', author: 'agent', text: stepFence({ op: 'subtract', title: 'Subtract slot from plate', status: 'failed', reason: 'The result was not a closed solid.', detail: 'boolean: the result has 2 open edges.' }) },
  { id: 'm-11', author: 'agent', text: stepFence({ op: 'chamfer', title: 'Chamfer top edges', value: 'C1', status: 'refused', reason: 'Edge 14 is shorter than the chamfer.' }) },
  { id: 'm-12', author: 'agent', text: stepFence({ op: 'sketch', title: 'Sketch slot on top face', value: '2 DOF free', status: 'unsure', reason: 'The sketch is not fully fixed: 2 degrees of freedom remain.', sequence: 9 }) },
  { id: 'm-13', author: 'agent', text: stepFence({ op: 'mirror', title: 'Mirror about YZ', status: 'unchecked' }) },
  { id: 'm-14', author: 'agent', text: stepFence(UNDONE_ROW) },
]

function PreviewBoard({ lines, processing = false, shot, undone }: { lines: BlackboardLine[]; processing?: boolean; shot: string; undone?: { lineId: string; row: object } }) {
  const [own, setOwn] = useState(lines)
  const turns = useMemo(() => {
    const t = turnsByFirstLine(own, null, processing)
    // Dev fixture only: the undone look (see MARKS_LINES).
    if (undone) for (const v of t.values()) if (v.lineIds.includes(undone.lineId)) v.rows.set(rowKey(undone.lineId, JSON.stringify(undone.row)), { mark: 'undone' })
    return t
  }, [own, processing, undone])
  const groups = useMemo(() => groupBlackboardLines(own), [own])
  // A plan edit on this page rewrites this preview's own copy of the plan
  // line (never the notebook), and is still shown below as captured.
  const outer = useContext(BoardPreviewContext)
  const planLine = [...turns.values()].find((t) => t.plan)?.plan?.lineId
  const actions = useMemo<CardActions | null>(
    () =>
      outer && {
        ...outer,
        editPlan: (text, message) => {
          if (planLine) setOwn((ls) => ls.map((l) => (l.id === planLine ? { ...l, text, updatedAt: l.updatedAt + 1 } : l)))
          outer.editPlan?.(text, message)
        },
      },
    [outer, planLine],
  )
  return (
    <div style={{ width: 380 }} className="rounded-xl border border-border bg-card py-2 text-foreground" data-shot={shot}>
      <BoardPreviewContext.Provider value={actions}>
        <BlackboardSection
          section={{ checkpoint: null, groups }}
          onCommit={noop}
          onDelete={noop}
          streamingLineId={null}
          turns={turns}
        />
      </BoardPreviewContext.Provider>
    </div>
  )
}

/** The eleven marks at their three sizes (states.html part 1), drawn by the app. */
function MarkLegend() {
  const icon: Record<StepMark, Parameters<typeof OpIcon>[0]['op']> = {
    todo: 'fillet', ongoing: 'hole', done: 'box', cert: 'check', wait: 'sketch', unsure: 'measure',
    refused: 'fillet', failed: 'subtract', skip: 'pattern-circular', undone: 'extrude', replaced: 'fillet',
  }
  return (
    <div style={{ width: 380 }} className="rounded-xl border border-border bg-card px-3 py-2 text-foreground" data-shot="legend">
      <div className="grid grid-cols-[1fr_32px_40px_28px_48px] items-center gap-y-1.5 text-[12px]">
        <span className="text-[11px] text-muted-foreground">Mark</span>
        <span className="text-[11px] text-muted-foreground">16 px</span>
        <span className="text-[11px] text-muted-foreground">badge</span>
        <span className="text-[11px] text-muted-foreground">pip</span>
        <span className="text-[11px] text-muted-foreground">×2</span>
        {STEP_MARKS.map((m) => (
          <Row key={m}>
            <span>{MARK_WORD[m]}</span>
            <StateMark mark={m} size={16} animate={m === 'ongoing'} />
            <OpIcon op={icon[m]} mark={m} animate={m === 'ongoing'} faint={m === 'todo' || m === 'skip'} />
            <StateMark mark={m} size={9} heavy animate={m === 'ongoing'} />
            <span className="relative block h-[44px] w-[44px]">
              <span style={{ transform: 'scale(2)', transformOrigin: 'top left' }} className="absolute left-1 top-2 inline-flex">
                <OpIcon op={icon[m]} mark={m} faint={m === 'todo' || m === 'skip'} />
              </span>
            </span>
          </Row>
        ))}
      </div>
    </div>
  )
}
const Row = ({ children }: { children: ReactNode }) => <>{children}</>

export function BoardTurnFixtures() {
  const [sent, setSent] = useState<string[]>([])
  const actions: CardActions = {
    selectChoice: (_source, value) => setSent((s) => [...s, `answer: ${value}`]),
    sendDetectedChoice: (value) => setSent((s) => [...s, `answer: ${value}`]),
    buildConcept: async () => ({ kind: 'refused', reason: 'preview only: nothing is built on this page' }),
    showStep: (sequence, label) => setSent((s) => [...s, `show the part at step ${sequence} (${label})`]),
    lineId: 'preview',
    askAgent: (text) => setSent((s) => [...s, `to the agent: ${text}`]),
    prefillComposer: (text) => setSent((s) => [...s, `in the message box: ${text}`]),
    stopTurn: () => setSent((s) => [...s, 'stop the turn']),
    editPlan: (_text, message) => setSent((s) => [...s, `plan line rewritten; to the agent: ${message}`]),
    copyText: (text) => setSent((s) => [...s, `copied: ${text}`]),
    editStep: (sequence) => setSent((s) => [...s, `edit the feature at step ${sequence}`]),
    // No timeline on this page: the sketch row's step 9 stands for a feature.
    findFeature: async (sequence) => sequence === 9,
  }
  const stages: { k: keyof typeof PLAN_STAGES; title: string }[] = [
    { k: 'a', title: '(a) The plan is stated' },
    { k: 'b', title: '(b) Mid-way, one step running' },
    { k: 'c', title: '(c) A refusal, then its replacement' },
    { k: 'd', title: '(d) Finished: checked, and waiting on you' },
  ]
  const boards: { title: string; note: string; lines: BlackboardLine[]; shot: string }[] = [
    {
      title: 'Written with step rows',
      note: 'One row per operation (icon, verb, ONE number, status); the refused fillet is the loud row; the kernel echoes fold into one build log at the end; the header carries the counts, the verdicts and the part sketch.',
      lines: toLines(PLATE_TURN_STEPS, 2000),
      shot: 'steps',
    },
    {
      title: 'Stored before step rows (a record)',
      note: 'The same turn as an older board stored it. Nothing is rewritten: its echoes stay as the build strip, its cards render as they did, and the header counts the echoes as its steps.',
      lines: toLines(PLATE_TURN_RECORDED, 0),
      shot: 'recorded',
    },
    {
      title: 'Every step status',
      note: 'done, a sketch with its timeline step (opens to "Show the part at step 4"), a datum, running, failed (red), refused (amber), have a look (blue), not checked (a done dot: ran, not checked), the check; last, a row over 48 characters, refused with its count instead of being cut.',
      lines: toLines(STEP_STATUSES_DEMO, 1000),
      shot: 'statuses',
    },
  ]
  return (
    <BoardPreviewContext.Provider value={actions}>
      <PartMeshContext.Provider value={resolveDevMesh}>
        <div className="space-y-5">
          <div>
            <div className="mb-0.5 text-xs font-medium text-foreground/90">The plate turn with a plan line, at four moments</div>
            <div className="mb-1.5 max-w-[780px] text-[11px] text-muted-foreground">
              The agent states its plan as one line; its steps show dashed and fill as the server's rows arrive. (a) to (c) are drawn
              as if the turn were still running, so the step being worked on carries the moving mark. Right-click a dashed step to
              reorder, skip or remove it: this page rewrites its own copy of the plan line and shows below what the agent would be told.
            </div>
            <div className="flex flex-wrap gap-4">
              {stages.map(({ k, title }) => (
                <div key={k}>
                  <div className="mb-1 text-[11px] font-medium text-foreground/80">{title}</div>
                  <PreviewBoard lines={toLines(PLATE_TURN_PLAN.slice(0, PLAN_STAGES[k].lines), 3000)} processing={PLAN_STAGES[k].live} shot={`plan-${k}`} />
                </div>
              ))}
            </div>
          </div>
          <div>
            <div className="mb-0.5 text-xs font-medium text-foreground/90">Every mark</div>
            <div className="mb-1.5 max-w-[780px] text-[11px] text-muted-foreground">
              The eleven marks alone, as a badge on the operation icon and as a header pip; then one board carrying each of them. The
              undone row's mark is set by hand on this page: a real row cannot say yet which step an undo reverted.
            </div>
            <div className="flex flex-wrap items-start gap-4">
              <MarkLegend />
              <PreviewBoard lines={toLines(MARKS_LINES, 1000)} processing shot="marks" undone={{ lineId: 'm-14', row: UNDONE_ROW }} />
            </div>
          </div>
          {boards.map((b) => (
            <div key={b.title}>
              <div className="mb-0.5 text-xs font-medium text-foreground/90">{b.title}</div>
              <div className="mb-1.5 max-w-[380px] text-[11px] text-muted-foreground">{b.note}</div>
              <PreviewBoard lines={b.lines} shot={b.shot} />
            </div>
          ))}
        </div>
        <div className="mt-2 max-w-[380px] rounded border border-dashed border-border/70 px-2 py-1 text-[11px]">
          <div className="text-muted-foreground">Preview only: an answer or a step link clicked above is shown here, not sent.</div>
          {sent.map((t, i) => (
            <div key={i} className="font-mono text-foreground/90">
              {t}
            </div>
          ))}
        </div>
      </PartMeshContext.Provider>
    </BoardPreviewContext.Provider>
  )
}
