import { useContext, useState } from 'react'
import {
  ArrowRight,
  ChevronDown,
  ChevronRight,
  CircleSlash,
  Lightbulb,
  RotateCw,
} from '@/components/ui/icons'
import type { RefusalCard as RefusalCardData } from '@/lib/blackboard-cards'
import { Chip } from './card-chrome'
import { CardText } from './CardText'
import { CardActionsContext } from './card-actions-context'
import { StateMark } from './StateMark'
import { RowMenu, menuAt, type RowMenuState } from './RowMenu'
import { needs } from './StepCard'
import { dismissRow, useDismissed, useRowState } from './row-state-context'
import { retryValue, rowMenu, type MenuAction } from '@/lib/row-menu'
import { rowKey } from '@/lib/blackboard-plan'

/**
 * TYPED REFUSAL CARD
 * ==================
 * A refusal is a RESULT, not an error: the kernel declining to answer
 * outside its verified envelope is the product working. So this card is calm
 * (amber, the colour of "needs you", never destructive red), names its reason VERBATIM (the
 * backend message is never paraphrased — the gdt.ts rule), and, where the
 * agent can offer them, lists the next actions that would make the operation
 * answerable.
 *
 * When the refusal rode the backend's structured error catalog
 * (`error_catalog.rs` via the MCP layer's `fail()` — see
 * `refusalCardSchema`), its typed fields are drawn too, each as visible
 * text (icon + word, never hover-only):
 *   - `error_code` — a mono chip, verbatim case (it is an identifier; the
 *     catalog's own doc names it the stable thing to branch on);
 *   - `retryable`  — icon + word. Absent renders NOTHING: the wire not
 *     saying is not the same as "not retryable";
 *   - `hint`       — the producer's own one-step guidance, labeled.
 */
export function RefusalCard({ card }: { card: RefusalCardData }) {
  // Round B1 (2026-12-21): one loud row -- "Refused", what, and the reason
  // as the kernel wrote it -- with the code, retry, hint and next steps
  // behind its arrow. The reason is never shortened; it wraps.
  const [open, setOpen] = useState(false)
  const [menu, setMenu] = useState<RowMenuState | null>(null)
  const actions = useContext(CardActionsContext)
  // Its fence body, for "Dismiss" (this screen only; the record stays).
  const source = JSON.stringify(card)
  const { scope } = useRowState(source)
  const key = scope ? rowKey(scope.lineId, source) : null
  const dismissed = useDismissed(key)
  const more = card.error_code !== undefined || card.retryable !== undefined || card.hint !== undefined || (card.options?.length ?? 0) > 0
  if (dismissed) return null
  const what = card.subject ?? 'the refused request'
  const retry = retryValue(`${card.reason}\n${card.hint ?? ''}`)
  const model = rowMenu({ kind: 'refused', title: `Refused ${what}`, hasDetail: more, retry })
  const items = model.items.map((it) => (it.enabled && !needs(it.id, actions) ? { ...it, enabled: false, why: 'Not available on this board.' } : it))
  const run = (id: MenuAction) => {
    if (id === 'retry') actions?.askAgent?.(retry ? `Retry ${what} at ${retry}.` : `Retry ${what}.`)
    else if (id === 'open-detail') setOpen(true)
    else if (id === 'dismiss' && key) dismissRow(key)
  }
  return (
    <div
      className="my-1 rounded-[4px] border-l-[3px] border-l-caution-border bg-caution-wash/60 px-1.5 py-1"
      data-refusal
      data-mark="refused"
      onContextMenu={(e) => setMenu(menuAt(e))}
    >
      <button
        type="button"
        disabled={!more}
        onClick={() => setOpen((v) => !v)}
        aria-expanded={more ? open : undefined}
        className="cad-focus flex w-full items-start gap-1.5 rounded-sm text-left enabled:hover:bg-accent/30"
      >
        <StateMark mark="refused" size={14} className="mt-[2px]" label={false} />
        <span className="min-w-0 flex-1 text-[13px] leading-snug">
          <span className="font-semibold text-foreground">Refused</span>
          {card.subject && <span className="text-muted-foreground"> · {card.subject}</span>}
          <span className="mt-0.5 block text-[12.5px] text-caution">{card.reason}</span>
        </span>
        {more && (
          <span className="mt-[3px] shrink-0 text-muted-foreground/70">
            {open ? <ChevronDown size={11} aria-hidden /> : <ChevronRight size={11} aria-hidden />}
          </span>
        )}
      </button>
      {open && (
        <div className="ml-5 mt-1 flex flex-col gap-1 pb-0.5 text-[12px] leading-relaxed text-foreground/85">
          {(card.error_code !== undefined || card.retryable !== undefined) && (
            <div className="flex flex-wrap items-center gap-1.5">
              {card.error_code !== undefined && (
                <Chip accent="info" title="The error's stable code: the field to branch on; the sentence above may change">
                  <span className="normal-case">{card.error_code}</span>
                </Chip>
              )}
              {card.retryable !== undefined &&
                (card.retryable ? (
                  <Chip accent="warn" title="The same call can succeed on a later attempt">
                    <RotateCw size={9} /> can retry
                  </Chip>
                ) : (
                  <Chip accent="neutral" title="The same call will be refused again: change the design or the value">
                    <CircleSlash size={9} /> same call refused again
                  </Chip>
                ))}
            </div>
          )}
          {card.hint !== undefined && (
            <div className="flex items-start gap-1.5">
              <Lightbulb size={11} className="mt-0.5 shrink-0 text-caution" aria-hidden />
              <span>
                <CardText text={card.hint} />
              </span>
            </div>
          )}
          {card.options !== undefined && card.options.length > 0 && (
            <div className="flex flex-col gap-0.5">
              <div className="text-[11px] text-muted-foreground">Next</div>
              {card.options.map((opt, i) => (
                <div key={i} className="flex items-start gap-1.5">
                  <ArrowRight size={11} className="mt-0.5 shrink-0 text-muted-foreground" aria-hidden />
                  <span>
                    <CardText text={opt} />
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
      {menu && <RowMenu at={menu} header={model.header} items={items} onClose={() => setMenu(null)} run={run} />}
    </div>
  )
}
