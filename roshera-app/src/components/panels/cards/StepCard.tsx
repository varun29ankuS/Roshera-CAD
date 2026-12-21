import { useContext, useState } from 'react'
import { cn } from '@/lib/utils'
import { stepTitleParts, type StepCard as StepCardData } from '@/lib/blackboard-cards'
import { STEP_ICON, STEP_STATUS_ICON, isLoudStep } from '@/lib/step-icons'
import { MODEL_GLYPHS } from '@/lib/model-glyphs'
import { CommandIcon } from '@/components/commands/command-ui'
import { ChevronDown, ChevronRight, uiIcon } from '@/components/ui/icons'
import { useHistoryView } from '@/stores/history-view-store'
import { CardText } from './CardText'
import { CardActionsContext } from './card-actions-context'

/**
 * STEP ROW -- one line of work (Blackboard round B1, 2026-12-21).
 *
 *   [op icon]  Hole ×4  counterbored M8        Ø15 × 8.6   ✓
 *
 * The operation's own ribbon icon, the verb in bold, what it acted on, ONE
 * number and a status glyph. A done row is one quiet line with no box; a row
 * that needs the engineer (refused, failed, could not be decided) gets the
 * amber or red rule and its one-line reason under it. Everything else -- the
 * full message, the numbers behind it -- opens behind the arrow, and a row
 * that knows its timeline step can move the viewport to it.
 */

const STATUS_CLASS = {
  done: 'text-emerald-600 dark:text-emerald-400',
  refused: 'text-caution',
  failed: 'text-red-600 dark:text-red-400',
  running: 'text-muted-foreground animate-spin',
  unsure: 'text-caution',
  unchecked: 'text-muted-foreground',
} as const

const STATUS_ICONS = Object.fromEntries(
  Object.entries(STEP_STATUS_ICON).map(([k, v]) => [k, uiIcon(v.ui)]),
) as Record<keyof typeof STEP_STATUS_ICON, ReturnType<typeof uiIcon>>

const OTHER_ICONS = Object.fromEntries(
  Object.values(STEP_ICON)
    .filter((r): r is { ui: Parameters<typeof uiIcon>[0] } => 'ui' in r)
    .map((r) => [r.ui, uiIcon(r.ui)]),
)

function OpIcon({ op }: { op: StepCardData['op'] }) {
  const ref = STEP_ICON[op]
  if ('command' in ref) return <CommandIcon id={ref.command} size={18} />
  if ('solid' in ref) {
    return (
      <svg
        width={18}
        height={18}
        viewBox="0 0 24 24"
        aria-hidden="true"
        className="shrink-0"
        // Our own drawn glyph (a constant, never text from a payload).
        dangerouslySetInnerHTML={{ __html: MODEL_GLYPHS[ref.solid] }}
      />
    )
  }
  const Icon = OTHER_ICONS[ref.ui]
  return <Icon size={16} className="text-muted-foreground" />
}

export function StepCard({ card }: { card: StepCardData }) {
  const [open, setOpen] = useState(false)
  const actions = useContext(CardActionsContext)
  const { verb, object } = stepTitleParts(card.title)
  const loud = isLoudStep(card.status)
  const failed = card.status === 'failed'
  const hasMore = card.detail !== undefined || card.sequence !== undefined
  const StatusIcon = STATUS_ICONS[card.status]
  const statusWord = STEP_STATUS_ICON[card.status].word
  const label = `${card.title}${card.value ? `, ${card.value}` : ''}: ${statusWord}`

  const row = (
    <>
      <span className="flex h-[18px] w-[18px] items-center justify-center">
        <OpIcon op={card.op} />
      </span>
      <span className="whitespace-nowrap font-semibold text-foreground">{verb}</span>
      <span className="min-w-0 truncate text-muted-foreground" title={object || undefined}>
        {object}
      </span>
      <span className="whitespace-nowrap font-mono text-[12px] tabular-nums text-foreground/90">{card.value ?? ''}</span>
      <span className={cn('flex w-[14px] justify-center', STATUS_CLASS[card.status])}>
        <StatusIcon size={14} aria-hidden />
      </span>
      <span className="flex w-3 justify-center text-muted-foreground/70">
        {hasMore ? open ? <ChevronDown size={11} aria-hidden /> : <ChevronRight size={11} aria-hidden /> : null}
      </span>
    </>
  )
  const grid = 'grid w-full grid-cols-[18px_auto_minmax(0,1fr)_auto_14px_12px] items-center gap-x-1.5 text-left text-[13px] leading-snug'

  return (
    <div
      data-step-row={card.status}
      className={cn(
        'my-px rounded-[4px] px-1 py-[3px]',
        loud && !failed && 'border-l-[3px] border-l-caution-border bg-caution-wash/60 pl-1',
        failed && 'border-l-[3px] border-l-red-500/80 bg-red-500/[0.06] pl-1',
      )}
    >
      {hasMore ? (
        <button
          type="button"
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          aria-label={label}
          className={cn(grid, 'cad-focus rounded-sm hover:bg-accent/40')}
        >
          {row}
        </button>
      ) : (
        <div role="group" aria-label={label} className={grid}>
          {row}
        </div>
      )}
      {card.reason && (
        <div className={cn('ml-[24px] mt-px text-[12.5px] leading-snug', failed ? 'text-red-700 dark:text-red-300' : loud ? 'text-caution' : 'text-muted-foreground')}>
          {card.reason}
        </div>
      )}
      {open && (
        <div className="ml-[24px] mt-1 flex flex-col gap-1 pb-1 text-[12.5px] leading-relaxed text-foreground/85">
          {card.detail !== undefined &&
            card.detail.split('\n').map((l, i) => (
              <div key={i} className="whitespace-pre-wrap break-words">
                <CardText text={l} />
              </div>
            ))}
          {card.sequence !== undefined && (
            <button
              type="button"
              onClick={() => {
                if (card.sequence === undefined) return
                if (actions?.showStep) actions.showStep(card.sequence, card.title)
                else useHistoryView.getState().view(card.sequence, card.title)
              }}
              className="cad-focus w-fit rounded border border-border px-2 py-0.5 text-[12px] text-foreground/85 hover:bg-accent"
            >
              Show the part at step {card.sequence}
            </button>
          )}
        </div>
      )}
    </div>
  )
}
