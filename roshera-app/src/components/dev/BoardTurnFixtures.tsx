import { useMemo, useState } from 'react'
import * as THREE from 'three'
import { BlackboardSection } from '@/components/panels/BlackboardSection'
import { BoardPreviewContext, type CardActions } from '@/components/panels/cards/card-actions-context'
import { PartMeshContext, type PartMeshResolver } from '@/components/panels/cards/part-mesh-context'
import { groupBlackboardLines } from '@/lib/blackboard-groups'
import { turnsByFirstLine } from '@/lib/blackboard-turns'
import type { SketchMesh } from '@/lib/concept-renderer'
import type { BlackboardLine } from '@/stores/blackboard-store'
import { PLATE_TURN_RECORDED, PLATE_TURN_STEPS, type FixtureLine } from './blackboard-turn-fixtures'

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

function PreviewBoard({ lines }: { lines: BlackboardLine[] }) {
  const turns = useMemo(() => turnsByFirstLine(lines, null), [lines])
  const groups = useMemo(() => groupBlackboardLines(lines), [lines])
  return (
    <div style={{ width: 380 }} className="rounded-xl border border-border bg-card py-2 text-foreground">
      <BlackboardSection
        section={{ checkpoint: null, groups }}
        onCommit={noop}
        onDelete={noop}
        streamingLineId={null}
        turns={turns}
      />
    </div>
  )
}

export function BoardTurnFixtures() {
  const [sent, setSent] = useState<string[]>([])
  const actions: CardActions = {
    selectChoice: (_source, value) => setSent((s) => [...s, `answer: ${value}`]),
    sendDetectedChoice: (value) => setSent((s) => [...s, `answer: ${value}`]),
    buildConcept: async () => ({ kind: 'refused', reason: 'preview only: nothing is built on this page' }),
    showStep: (sequence, label) => setSent((s) => [...s, `show the part at step ${sequence} (${label})`]),
    lineId: 'preview',
  }
  const boards: { title: string; note: string; lines: BlackboardLine[] }[] = [
    {
      title: 'Written with step rows',
      note: 'One row per operation (icon, verb, ONE number, status); the refused fillet is the loud row; the kernel echoes fold into one build log at the end; the header carries the counts, the verdicts and the part sketch.',
      lines: toLines(PLATE_TURN_STEPS, 2000),
    },
    {
      title: 'Stored before step rows (a record)',
      note: 'The same turn as an older board stored it. Nothing is rewritten: its echoes stay as the build strip, its cards render as they did, and the header counts the echoes as its steps.',
      lines: toLines(PLATE_TURN_RECORDED, 0),
    },
    {
      title: 'Every step status',
      note: 'done, a sketch with its timeline step (opens to "Show the part at step 4"), a datum, running, failed (red), refused (amber), could not be decided (amber), not checked, the check; last, a row over 48 characters, refused with its count instead of being cut.',
      lines: toLines(STEP_STATUSES_DEMO, 1000),
    },
  ]
  return (
    <BoardPreviewContext.Provider value={actions}>
      <PartMeshContext.Provider value={resolveDevMesh}>
        <div className="space-y-5">
          {boards.map((b) => (
            <div key={b.title}>
              <div className="mb-0.5 text-xs font-medium text-foreground/90">{b.title}</div>
              <div className="mb-1.5 max-w-[380px] text-[11px] text-muted-foreground">{b.note}</div>
              <PreviewBoard lines={b.lines} />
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
