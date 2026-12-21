import { useContext, useEffect, useState, type CSSProperties } from 'react'
import { cn } from '@/lib/utils'
import { stepTitleParts, type StepCard as StepCardData } from '@/lib/blackboard-cards'
import { STEP_STATUS_ICON } from '@/lib/step-icons'
import { markOfStatus, MARK_WORD, type StepMark } from '@/lib/step-marks'
import { askWhyText, retryValue, rowMenu, type MenuAction, type RowMenuKind } from '@/lib/row-menu'
import { rowKey } from '@/lib/blackboard-plan'
import { ChevronDown, ChevronRight } from '@/components/ui/icons'
import { useHistoryView } from '@/stores/history-view-store'
import { CardText } from './CardText'
import { CardActionsContext, type CardActions } from './card-actions-context'
import { OpIcon, StateMark } from './StateMark'
import { RowMenu, menuAt, type RowMenuState } from './RowMenu'
import { dismissRow, useDismissed, useRowState } from './row-state-context'

/**
 * STEP ROW -- one line of work (Blackboard round B1, 2026-12-21; marks B3).
 *
 *   [op icon●]  Hole ×4  counterbored M8        Ø15 × 8.6   ›
 *
 * The operation's own ribbon icon with its STATE MARK as a corner badge
 * (`lib/step-marks.ts`: B3 dropped B1's trailing status cell), the verb in
 * bold, what it acted on, ONE number. A done row is one quiet line with no
 * box; a row that needs the engineer gets a rule and its one-line reason:
 * amber refused, red failed, blue "have a look" (unsure). A row a retry
 * replaced fades and points down to its replacement; an undone row is struck
 * through. Everything else opens behind the arrow, and right-click offers
 * what can be done with the row (`lib/row-menu.ts`).
 */

/** Each loud row's ground; the badge's halo takes the same colour. */
const GROUND: Partial<Record<StepMark, string>> = {
  refused: 'color-mix(in oklab, var(--caution-wash) 60%, var(--card))',
  failed: 'color-mix(in oklab, rgb(239 68 68) 6%, var(--card))',
  unsure: 'color-mix(in oklab, rgb(14 165 233) 8%, var(--card))',
  wait: 'color-mix(in oklab, rgb(14 165 233) 8%, var(--card))',
}
const NOW_GROUND = 'color-mix(in oklab, var(--accent) 45%, var(--card))'
const RULE: Partial<Record<StepMark, string>> = {
  refused: 'border-l-[3px] border-l-caution-border pl-1',
  failed: 'border-l-[3px] border-l-red-500/80 pl-1',
  unsure: 'border-l-[3px] border-l-sky-500 pl-1',
}
const REASON_TONE: Partial<Record<StepMark, string>> = {
  refused: 'text-caution',
  failed: 'text-red-700 dark:text-red-300',
  unsure: 'text-sky-700 dark:text-sky-300',
}

const MENU_KIND: Record<StepMark, RowMenuKind> = {
  todo: 'planned',
  ongoing: 'ongoing',
  done: 'done',
  cert: 'cert',
  wait: 'question',
  unsure: 'unsure',
  refused: 'refused',
  failed: 'failed',
  skip: 'skipped',
  undone: 'undone',
  replaced: 'replaced',
}

/** Which actions an item needs; without them it is greyed ("not here"). */
export function needs(id: MenuAction, a: CardActions | null): boolean {
  if (!a) return false
  switch (id) {
    case 'edit-step':
      return a.editStep !== undefined
    case 'copy-value':
    case 'copy-cert':
      return a.copyText !== undefined
    case 'ask-why':
    case 'ask-back':
      return a.prefillComposer !== undefined
    case 'retry':
      return a.askAgent !== undefined
    case 'stop':
      return a.stopTurn !== undefined
    default:
      return true
  }
}

/** Bring a row into view by its key (the replaced row's arrow). */
function revealRow(key: string) {
  const el = document.querySelector<HTMLElement>(`[data-row-key="${CSS.escape(key)}"]`)
  if (!el) return
  el.scrollIntoView({ block: 'nearest', behavior: 'smooth' })
  el.querySelector<HTMLElement>('button')?.focus()
}

export function StepCard({ card, source }: { card: StepCardData; source: string }) {
  const [open, setOpen] = useState(false)
  const [menu, setMenu] = useState<RowMenuState | null>(null)
  const [feature, setFeature] = useState<'looking' | 'found' | 'none'>('looking')
  const actions = useContext(CardActionsContext)
  const { state, scope } = useRowState(source)
  const key = scope ? rowKey(scope.lineId, source) : null
  const dismissed = useDismissed(key)
  const { verb, object } = stepTitleParts(card.title)
  const planWords = scope?.slot?.planWords ?? null
  const mark: StepMark = state?.mark ?? markOfStatus(card.status)
  const live = scope?.turn?.live ?? false
  const now = mark === 'ongoing' && (scope?.slot?.now ?? live)
  const hasMore = card.detail !== undefined || card.sequence !== undefined
  const statusWord = STEP_STATUS_ICON[card.status].word
  const word = mark === 'replaced' || mark === 'undone' ? MARK_WORD[mark] : statusWord
  const label = `${card.title}${card.value ? `, ${card.value}` : ''}: ${word}`

  // "Edit this step" needs the timeline to name a feature at this step:
  // looked up when the menu opens, greyed until it answers.
  const seq = card.sequence
  useEffect(() => {
    if (!menu || seq === undefined) return
    if (!actions?.findFeature) {
      setFeature('none')
      return
    }
    let live = true
    setFeature('looking')
    actions.findFeature(seq).then(
      (found) => live && setFeature(found ? 'found' : 'none'),
      () => live && setFeature('none'),
    )
    return () => {
      live = false
    }
  }, [menu, seq, actions])

  if (dismissed) return null

  const ground = now ? NOW_GROUND : GROUND[mark]
  const style = ground ? ({ background: ground, '--halo': ground } as CSSProperties) : undefined
  const tone = mark === 'todo' || mark === 'skip'
  const struck = mark === 'undone'
  const text = card.reason ?? (card.detail ? card.detail.split('\n')[0] : undefined)

  const model = rowMenu({
    kind: MENU_KIND[mark],
    title: card.title,
    value: card.value,
    hasDetail: hasMore || card.reason !== undefined,
    sequence: seq,
    feature,
    retry: mark === 'refused' ? retryValue(`${card.reason ?? ''}\n${card.detail ?? ''}`, card.value) : undefined,
    canStop: live,
  })
  const items = model.items.map((it) => (it.enabled && !needs(it.id, actions) ? { ...it, enabled: false, why: 'Not available on this board.', shortcut: undefined } : it))
  const run = (id: MenuAction) => {
    switch (id) {
      case 'show-step':
        if (seq === undefined) return
        if (actions?.showStep) actions.showStep(seq, card.title)
        else useHistoryView.getState().view(seq, card.title)
        return
      case 'edit-step':
        if (seq !== undefined) actions?.editStep?.(seq)
        return
      case 'copy-value':
        if (card.value) actions?.copyText?.(card.value)
        return
      case 'ask-why':
        actions?.prefillComposer?.(askWhyText(card.title, card.value))
        return
      case 'retry': {
        const at = retryValue(`${card.reason ?? ''}\n${card.detail ?? ''}`, card.value)
        actions?.askAgent?.(at ? `Retry "${card.title}" at ${at}.` : `Retry "${card.title}${card.value ? ` ${card.value}` : ''}".`)
        return
      }
      case 'open-detail':
        setOpen(true)
        return
      case 'dismiss':
        if (key) dismissRow(key)
        return
      case 'go-to-replacement':
        if (state?.replacedByKey) revealRow(state.replacedByKey)
        return
      case 'stop':
        actions?.stopTurn?.()
        return
      default:
        return
    }
  }

  const row = (
    <>
      <OpIcon op={card.op} mark={mark} animate={now} faint={tone} />
      <span className={cn('whitespace-nowrap font-semibold', tone || mark === 'replaced' ? 'font-medium text-muted-foreground' : 'text-foreground', struck && 'text-muted-foreground line-through')}>
        {verb}
      </span>
      {planWords ? (
        // In a plan's slot: the operation's own verb and value (checked), and
        // the plan's name for what it acted on -- a name, not a measurement.
        <span className={cn('min-w-0 truncate text-muted-foreground', struck && 'line-through')} title={`${card.title}: the plan calls it ${planWords}`}>
          <span className="mr-1 text-muted-foreground/60">·</span>
          {planWords}
        </span>
      ) : (
        <span className={cn('min-w-0 truncate text-muted-foreground', struck && 'line-through')} title={object || undefined}>
          {object}
        </span>
      )}
      <span className={cn('whitespace-nowrap font-mono text-[12px] tabular-nums', tone ? 'text-muted-foreground' : 'text-foreground/90', struck && 'text-muted-foreground line-through')}>
        {card.value ?? ''}
      </span>
      <span className="flex w-3 justify-center text-muted-foreground/70">
        {hasMore ? open ? <ChevronDown size={11} aria-hidden /> : <ChevronRight size={11} aria-hidden /> : null}
      </span>
    </>
  )
  const grid = 'grid w-full grid-cols-[18px_auto_minmax(0,1fr)_auto_12px] items-center gap-x-1.5 text-left text-[13px] leading-snug'

  return (
    <div
      data-step-row={card.status}
      data-mark={mark}
      data-row-key={key ?? undefined}
      onContextMenu={(e) => setMenu(menuAt(e))}
      style={style}
      className={cn('my-px rounded-[4px] px-1 py-[3px]', RULE[mark], mark === 'replaced' && 'opacity-55')}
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
      {mark === 'replaced' ? (
        <div className="ml-[24px] mt-px flex items-start gap-1 text-[12.5px] leading-snug text-muted-foreground">
          <StateMark mark="replaced" size={12} className="mt-[2px]" label={false} />
          <span>
            Replaced by {state?.replacedBy}
            {text ? `: ${text}` : '.'}
          </span>
        </div>
      ) : (
        card.reason && <div className={cn('ml-[24px] mt-px text-[12.5px] leading-snug', REASON_TONE[mark] ?? 'text-muted-foreground')}>{card.reason}</div>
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
              onClick={() => run('show-step')}
              className="cad-focus w-fit rounded border border-border px-2 py-0.5 text-[12px] text-foreground/85 hover:bg-accent"
            >
              Show the part at step {card.sequence}
            </button>
          )}
        </div>
      )}
      {menu && <RowMenu at={menu} header={model.header} items={items} onClose={() => setMenu(null)} run={run} />}
    </div>
  )
}
