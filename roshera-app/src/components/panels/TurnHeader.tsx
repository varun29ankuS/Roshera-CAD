import { cn } from '@/lib/utils'
import { turnHeadline, type TurnView } from '@/lib/blackboard-turns'
import { Bot } from '@/components/ui/icons'
import { TurnEvidenceStrip } from './TurnEvidenceStrip'
import { PartSketch } from './cards/PartSketch'

/**
 * TURN HEADER (Blackboard round B1, 2026-12-21)
 * =============================================
 * One row at the top of every turn that did work:
 *
 *   [sketch]  🤖 6 steps · 1 refused · 1 question · 38 s
 *             ⛨ ✓ sound  ✓ part sound
 *
 * The counts come from the turn's own lines (`lib/blackboard-turns.ts`), the
 * marks are its certificates (`TurnEvidenceStrip`). The newest turn also
 * shows the part it ended on, drawn in the pencil look from the part's own
 * mesh -- an earlier turn would need the part as it stood then, which needs
 * the timeline step on every operation's reply (not yet sent), so earlier
 * turns show no picture rather than today's part.
 */

const TONE = {
  plain: 'text-muted-foreground',
  warn: 'text-caution',
  fail: 'text-red-600 dark:text-red-400',
  ask: 'text-sky-700 dark:text-sky-300',
} as const

export function TurnHeader({ turn }: { turn: TurnView }) {
  const words = turnHeadline(turn.summary)
  const sketchPart = turn.latest ? turn.summary.partId : null
  return (
    <div className="mx-2 mb-1 mt-2 flex items-center gap-2.5 border-b border-border/70 pb-1.5" data-turn-header={turn.firstLineId}>
      {sketchPart !== null && <PartSketch partId={sketchPart} size={60} label="The part after this turn" />}
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-x-1 text-[12px]">
          <Bot size={13} className="mr-0.5 shrink-0 text-foreground/80" aria-hidden />
          {words.map((w, i) => (
            <span key={w.text} className={cn('whitespace-nowrap', TONE[w.tone], i === 0 && 'font-medium text-foreground/90')}>
              {i > 0 && <span className="mr-1 text-muted-foreground/50">·</span>}
              {w.text}
            </span>
          ))}
        </div>
        {turn.evidence.verdict !== null && (
          <div className="mt-1">
            <TurnEvidenceStrip evidence={turn.evidence} />
          </div>
        )}
      </div>
    </div>
  )
}
