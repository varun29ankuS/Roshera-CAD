import { useState } from 'react'
import {
  ChevronDown,
  ChevronRight,
} from '@/components/ui/icons'
import { cn } from '@/lib/utils'
import type { BlackboardSection as BlackboardSectionData } from '@/lib/blackboard-groups'
import { BlackboardLine } from './BlackboardLine'
import { boardItems, type TurnView } from '@/lib/blackboard-turns'
import { BuildStepStrip } from './BuildStepStrip'
import { TurnHeader } from './TurnHeader'
import { LivePartContext } from './cards/part-mesh-context'
import { PlanScopeContext, RowScopeContext, type PlanScope } from './cards/row-state-context'

/**
 * One notebook section: a sticky, collapsible header naming the checkpoint
 * that was open when its lines were written, followed by those lines
 * (still run through `groupBlackboardLines`'s own build-strip collapsing —
 * see `blackboard-groups.ts`'s `groupBlackboardByCheckpoint` doc). `null`
 * checkpoint = the unlabelled leading section; it renders with no header
 * at all rather than an invented name.
 *
 * Collapsing is purely a render decision — the section's `groups` (and the
 * lines inside them) are untouched either way, so toggling can never
 * reorder, alter, or drop board content.
 */
export function BlackboardSection({
  section,
  onCommit,
  onDelete,
  streamingLineId,
  onCancel,
  turns,
  defaultCollapsed = false,
}: {
  section: BlackboardSectionData
  onCommit: (id: string, text: string) => void
  onDelete: (id: string) => void
  streamingLineId: string | null
  onCancel?: (() => void) | undefined
  /** Every turn on the board, keyed by its first line (`lib/blackboard-turns.ts`
   *  `turnsByFirstLine`, computed once over the whole notebook by
   *  `Blackboard.tsx`): its header -- counts and certificate marks -- is drawn
   *  before that line. */
  turns: ReadonlyMap<string, TurnView>
  /** Initial state only (Blackboard.tsx passes true for every checkpoint
   *  section except the last, so a long notebook opens on CURRENT work).
   *  The user's toggle always wins afterwards — this never forces a
   *  section shut on re-render, and the leading unlabelled section (no
   *  header, no toggle) is never collapsed by the caller. */
  defaultCollapsed?: boolean
}) {
  const [collapsed, setCollapsed] = useState(defaultCollapsed)
  const { checkpoint, groups } = section

  // How many real lines this section holds (a build strip stands for each
  // of its underlying lines). Shown in the header whether open or closed:
  // a collapsed section must say how much it holds without a hover — the
  // count is the "nothing is hidden" receipt.
  const lineCount = groups.reduce(
    (n, g) => n + (g.kind === 'build-strip' ? g.lines.length : 1),
    0,
  )

  // Each turn's header before its first line, and -- in a turn written with
  // step rows -- its kernel echoes folded into one "build log" row at its end
  // (`boardItems`). Every line is still drawn exactly once.
  const items = boardItems(groups, turns)
  // The lines of the newest turn that names a part: only there may a Part
  // card draw the part (LivePartContext).
  const liveLines = new Set([...turns.values()].find((t) => t.latest)?.lineIds ?? [])
  // Each line's turn (round B3): its rows' marks, the rows its plan draws in
  // their slots, and -- on the plan line -- the plan itself.
  const turnOfLine = new Map<string, TurnView>()
  for (const t of turns.values()) for (const id of t.lineIds) turnOfLine.set(id, t)
  const planScopeOf = (lineId: string, t: TurnView | undefined): PlanScope | null => {
    if (!t) return null
    const isPlan = t.plan?.lineId === lineId
    const superseded = t.supersededPlans.has(lineId)
    if (!isPlan && !superseded) return null
    return { plan: isPlan ? t.plan : null, superseded, turn: t, lines: new Map(t.run.map((l) => [l.id, l])), onCommit }
  }

  const body = collapsed ? null : (
    <div>
      {items.map((it) => {
        if (it.kind === 'header') return <TurnHeader key={`h-${it.turn.firstLineId}`} turn={it.turn} />
        if (it.kind === 'log') {
          return (
            <BuildStepStrip key={`log-${it.lines[0].id}`} lines={it.lines} onCommit={onCommit} onDelete={onDelete} log />
          )
        }
        const g = it.group
        return g.kind === 'build-strip' ? (
          <BuildStepStrip key={g.lines[0].id} lines={g.lines} onCommit={onCommit} onDelete={onDelete} />
        ) : (
          <LivePartContext.Provider key={g.line.id} value={liveLines.has(g.line.id)}>
            <RowScopeContext.Provider value={{ lineId: g.line.id, turn: turnOfLine.get(g.line.id) ?? null }}>
              <PlanScopeContext.Provider value={planScopeOf(g.line.id, turnOfLine.get(g.line.id))}>
                <BlackboardLine
                  line={g.line}
                  onCommit={onCommit}
                  onDelete={onDelete}
                  streaming={g.line.id === streamingLineId}
                  onCancel={g.line.id === streamingLineId ? onCancel : undefined}
                />
              </PlanScopeContext.Provider>
            </RowScopeContext.Provider>
          </LivePartContext.Provider>
        )
      })}
    </div>
  )

  // The leading (unlabelled) section carries no checkpoint name and no
  // header chrome — it's the notebook's un-sectioned prologue, not a
  // feature with an invented title.
  if (!checkpoint) {
    return body
  }

  return (
    <div>
      <button
        type="button"
        onClick={() => setCollapsed((v) => !v)}
        title={checkpoint.name}
        aria-expanded={!collapsed}
        className={cn(
          'sticky top-0 z-10 flex w-full items-center gap-1.5 px-3 py-1',
          'bg-card border-b border-border',
          'text-left text-[11px] font-medium text-foreground/80 hover:text-foreground transition-colors',
        )}
      >
        {collapsed ? (
          <ChevronRight size={11} className="shrink-0 text-muted-foreground/60" />
        ) : (
          <ChevronDown size={11} className="shrink-0 text-muted-foreground/60" />
        )}
        <span className="truncate">{checkpoint.name}</span>
        <span className="ml-1 shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground/50">
          {lineCount} {lineCount === 1 ? 'line' : 'lines'}
        </span>
      </button>
      {body}
    </div>
  )
}
