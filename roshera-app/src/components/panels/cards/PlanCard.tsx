import { useContext, useState, type CSSProperties } from 'react'
import { cn } from '@/lib/utils'
import { stepTitleParts, type PlanCard as PlanCardData, type PlanStep } from '@/lib/blackboard-cards'
import { cardKindFromLanguage } from '@/lib/blackboard-cards'
import { editPlan, firstOpenSlot, planEditMessage, planObjectWords, replacePlanFence, type PlanEdit, type PlanSlot, type WorkRow } from '@/lib/blackboard-plan'
import { rowMenu, type MenuAction, type RowMenuKind } from '@/lib/row-menu'
import { MARK_WORD, type StepMark } from '@/lib/step-marks'
import { ListChecks } from '@/components/ui/icons'
import type { BlackboardLine } from '@/stores/blackboard-store'
import { CardRenderer } from './CardRenderer'
import { CardActionsContext } from './card-actions-context'
import { OpIcon } from './StateMark'
import { RowMenu, menuAt, type RowMenuState } from './RowMenu'
import { needs } from './StepCard'
import { PlanScopeContext, RowScopeContext, type PlanScope } from './row-state-context'
import { useLineCardActions } from './use-line-actions'

/**
 * THE PLAN LINE (Blackboard round B3, 2026-12-21; Varun's decision 5)
 * ===================================================================
 * The agent states its plan as one line; its steps are drawn here, in plan
 * order. A step still to do is a dashed row (grey words, a faint icon, the
 * dashed circle); as the server's row for it arrives, the row itself is
 * drawn in its place (`lib/blackboard-plan.ts` matches them), and not again
 * where it was written. A refused row a retry replaced stays above its
 * replacement, faded, pointing down to it. The first step still open is the
 * one running while the turn runs.
 *
 * Right-click on a step still to do: Do this next / Skip / Move up / Move
 * down / Remove from plan. Each rewrites this plan fence and tells the agent
 * (`CardActions.editPlan`), recorded on the board as a note.
 */

const MENU_KIND: Partial<Record<StepMark, RowMenuKind>> = { todo: 'planned', ongoing: 'ongoing', skip: 'skipped' }

/** A row of another line, drawn in its slot inside its own line's scope. */
function SlotRow({ row, line, scope, now, step }: { row: WorkRow; line: BlackboardLine; scope: PlanScope; now: boolean; step: PlanStep }) {
  const actions = useLineCardActions(line, scope.onCommit)
  const kind = cardKindFromLanguage(`roshera:${row.kind}`)
  if (kind === null) return null
  // The row is drawn here, not on its own line: the turn header's marks find
  // its line through this id (TurnEvidenceStrip's `[data-line-ids~=…]`).
  return (
    <div data-line-ids={row.lineId}>
      <CardActionsContext.Provider value={actions}>
        <RowScopeContext.Provider value={{ lineId: row.lineId, turn: scope.turn, slot: { now, planWords: row.kind === 'step' ? planObjectWords(step, row.title) : null } }}>
          <CardRenderer kind={kind} source={row.source} />
        </RowScopeContext.Provider>
      </CardActionsContext.Provider>
    </div>
  )
}

/** A step not yet done: dashed, or running now, or skipped. */
function PlannedRow({
  step,
  mark,
  slotIndex,
  animate,
  plan,
  source,
  firstOpen,
}: {
  step: PlanStep
  mark: StepMark
  slotIndex: number
  animate: boolean
  plan: PlanCardData
  source: string
  firstOpen: number
}) {
  const [menu, setMenu] = useState<RowMenuState | null>(null)
  const actions = useContext(CardActionsContext)
  const scope = useContext(PlanScopeContext)
  const { verb, object } = step.op === 'ask' ? { verb: 'Ask', object: step.title.replace(/^Ask\s+/i, '') } : stepTitleParts(step.title)
  const now = mark === 'ongoing'
  const ground = now ? 'color-mix(in oklab, var(--accent) 45%, var(--card))' : undefined
  const style = ground ? ({ background: ground, '--halo': ground } as CSSProperties) : undefined
  const model = rowMenu({
    kind: MENU_KIND[mark] ?? 'planned',
    title: step.title,
    value: step.value,
    hasDetail: false,
    canStop: animate,
    plan: { index: slotIndex, length: plan.steps.length, firstOpen },
  })
  const planLine = scope?.plan?.lineId
  const items = model.items.map((it) =>
    it.enabled && ((it.id.startsWith('plan-') && (!actions?.editPlan || !planLine)) || !needs(it.id, actions))
      ? { ...it, enabled: false, why: 'Not available on this board.', shortcut: undefined }
      : it,
  )
  const run = (id: MenuAction) => {
    if (id === 'stop') {
      actions?.stopTurn?.()
      return
    }
    const edit = { 'plan-next': 'next', 'plan-skip': 'skip', 'plan-unskip': 'unskip', 'plan-up': 'up', 'plan-down': 'down', 'plan-remove': 'remove' }[id as string] as PlanEdit | undefined
    if (!edit || !scope || !planLine) return
    const next = editPlan(plan, slotIndex, edit, firstOpen)
    const line = scope.lines.get(planLine)
    if (!next || !line) return
    const text = replacePlanFence(line.text, source, next)
    if (text !== null) actions?.editPlan?.(text, planEditMessage(plan, slotIndex, edit))
  }
  const faint = mark === 'todo' || mark === 'skip'
  return (
    <div
      data-mark={mark}
      data-plan-step={slotIndex}
      onContextMenu={(e) => setMenu(menuAt(e))}
      style={style}
      className="my-px rounded-[4px] px-1 py-[3px]"
    >
      <div
        role="group"
        aria-label={`Step ${slotIndex + 1} of the plan, ${step.title}${step.value ? `, ${step.value}` : ''}: ${MARK_WORD[mark]}`}
        className="grid w-full grid-cols-[18px_auto_minmax(0,1fr)_auto_12px] items-center gap-x-1.5 text-left text-[13px] leading-snug"
      >
        <OpIcon op={step.op} mark={mark} animate={animate} faint={faint} />
        <span className={cn('whitespace-nowrap', faint ? 'font-medium text-muted-foreground' : 'font-semibold text-foreground')}>{verb}</span>
        <span className={cn('min-w-0 truncate', faint ? 'text-muted-foreground/75' : 'text-muted-foreground')} title={object || undefined}>
          {object}
        </span>
        <span className={cn('whitespace-nowrap font-mono text-[12px] tabular-nums', faint ? 'text-muted-foreground' : 'text-foreground/90')}>{step.value ?? ''}</span>
        <span />
      </div>
      {menu && <RowMenu at={menu} header={model.header} items={items} onClose={() => setMenu(null)} run={run} />}
    </div>
  )
}

function Slot({ slot, scope, plan, source, firstOpen }: { slot: PlanSlot; scope: PlanScope; plan: PlanCardData; source: string; firstOpen: number }) {
  const now = slot.mark === 'ongoing' && scope.turn.live
  const draw = (row: WorkRow, isNow: boolean) => {
    const line = scope.lines.get(row.lineId)
    return line ? <SlotRow key={row.key} row={row} line={line} scope={scope} now={isNow} step={slot.step} /> : null
  }
  if (slot.row) {
    return (
      <>
        {slot.replaced.map((r) => draw(r, false))}
        {draw(slot.row, now)}
      </>
    )
  }
  return <PlannedRow step={slot.step} mark={slot.mark} slotIndex={slot.index} animate={now} plan={plan} source={source} firstOpen={firstOpen} />
}

export function PlanCard({ card, source }: { card: PlanCardData; source: string }) {
  const scope = useContext(PlanScopeContext)
  if (scope?.superseded) {
    return (
      <div className="my-px flex items-center gap-1.5 px-1 py-[3px] text-[12px] text-muted-foreground" data-plan="superseded">
        <ListChecks size={13} className="shrink-0" aria-hidden />
        A plan of {card.steps.length} {card.steps.length === 1 ? 'step' : 'steps'}, replaced by a later plan.
      </div>
    )
  }
  const plan = scope?.plan
  if (!scope || !plan || plan.source !== source) {
    // Outside its turn (nothing to fill it from): the steps as stated.
    return (
      <div className="my-0.5" data-plan="stated">
        {card.steps.map((step, i) => (
          <PlannedRow key={i} step={step} mark={step.skip ? 'skip' : 'todo'} slotIndex={i} animate={false} plan={card} source={source} firstOpen={-1} />
        ))}
      </div>
    )
  }
  const firstOpen = firstOpenSlot(plan.match)
  return (
    <div className="my-0.5" data-plan={plan.lineId}>
      {plan.match.slots.map((slot) => (
        <Slot key={slot.index} slot={slot} scope={scope} plan={plan.card} source={source} firstOpen={firstOpen} />
      ))}
    </div>
  )
}
