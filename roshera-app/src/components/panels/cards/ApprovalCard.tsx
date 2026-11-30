import { useEffect, useId, useState, type ComponentType, type ReactNode } from 'react'
import { Check, CircleSlash, Clock, Lock } from '@/components/ui/icons'
import {
  formatAskedAt,
  formatChange,
  resultLine,
  type ApprovalCardState,
  type ApprovalsBoard,
  type Decision,
} from '@/lib/approvals'
import { cn } from '@/lib/utils'
import { CardShell, Chip, type CardAccent } from './card-chrome'
import { AgentIcon, DimensionIcon, DrawingSheetIcon, ValueChangeIcon } from './cert-icons'
import { RevealContext } from './reveal-context'

/**
 * APPROVAL CARD
 * =============
 * The agent asked to change a value; the backend's policy holds the change
 * until a person approves it. This card is where that person reads the ask
 * and answers it in one click (lib/approvals.ts holds the rules).
 *
 * Voice: the APP's words are sans (heading, row names, buttons, result); the
 * AGENT's words are mono (its summary, the values and ids it sent). The card
 * sits in `.board-type`, which sets the board's mechanical face on the whole
 * card, so every app string here says `font-sans` explicitly.
 *
 * Colour is state only: caution amber with a ▲ while it waits on you, the
 * pressed button takes the amber selection FILL, hover is the viewport's
 * pre-highlight blue (`--cad-hovered`), and a closed card keeps its verdict
 * in the glyph. Approve and Decline look the same: a default biases the judge.
 */

type RowIcon = ComponentType<{ size?: number | string; className?: string }>

/** One certificate-style row: icon · claim · the value the agent sent. */
function RequestRow({ icon: Icon, name, value, title, first = false }: {
  icon: RowIcon
  name: string
  value: string
  title?: string
  first?: boolean
}) {
  return (
    <div
      title={title ?? value}
      className={cn(
        'flex items-center gap-2 border-b border-border/30 py-1 text-[11px] leading-4',
        first && 'mt-2 border-t border-t-border/60',
      )}
    >
      <span aria-hidden className="inline-flex w-4 shrink-0 text-muted-foreground">
        <Icon size={16} />
      </span>
      <span className="w-[4.5rem] shrink-0 font-sans text-muted-foreground">{name}</span>
      <span className="cad-readout min-w-0 flex-1 truncate text-foreground/90">{value}</span>
    </div>
  )
}

function DecisionButton({ label, busyLabel, chosen, disabled, onClick }: {
  label: string
  busyLabel: string
  chosen: boolean
  disabled: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className={cn(
        'cad-focus inline-flex h-7 min-w-[5.5rem] items-center justify-center rounded border px-3 font-sans text-[11px] font-medium',
        // The person's own choice takes the selection fill; hover is blue.
        chosen ? 'cad-row-selected border-transparent text-foreground' : 'border-border text-foreground/90',
        !disabled && 'cad-row-hover cursor-pointer hover:border-[var(--cad-hovered)]',
        disabled && !chosen && 'opacity-50',
        'disabled:cursor-not-allowed',
      )}
    >
      {chosen ? busyLabel : label}
    </button>
  )
}

function statusOf(card: ApprovalCardState): { accent: CardAccent; chip: ReactNode } {
  if (card.phase === 'open') {
    return {
      accent: 'warn',
      chip: (
        <Chip accent="warn" title="The agent is waiting on your decision">
          ▲ waiting on you
        </Chip>
      ),
    }
  }
  if (card.phase === 'sending' || card.phase === 'checking') {
    return { accent: 'warn', chip: <Chip accent="neutral" dashed>{card.phase}</Chip> }
  }
  const state = card.result?.state ?? 'gone'
  const passed = state === 'approved' || state === 'used'
  return { accent: passed ? 'pass' : 'neutral', chip: <Chip accent={passed ? 'pass' : 'neutral'}>{state}</Chip> }
}

export function ApprovalCard({ card, now, onDecide, onDismiss, onSeen }: {
  card: ApprovalCardState
  /** The clock the asked-at time is read against (same day: time only). */
  now: Date
  onDecide: (id: string, decision: Decision, note: string) => void
  onDismiss: (id: string) => void
  /** The card has mounted: an arrival prints once, never again. */
  onSeen: (id: string) => void
}) {
  const r = card.request
  const [note, setNote] = useState('')
  const noteId = useId()
  const open = card.phase === 'open'
  const closed = card.phase === 'resolved'
  const title = closed ? 'Approval request' : 'Approval needed'
  const { accent, chip } = statusOf(card)
  const line = resultLine(card)

  useEffect(() => {
    if (card.fresh) onSeen(r.id)
  }, [card.fresh, onSeen, r.id])

  const asker = r.requested_by.user_id ? `${r.requested_by.agent} · ${r.requested_by.user_id}` : r.requested_by.agent
  const askedAt = formatAskedAt(r.requested_at, now)

  return (
    // Prints line by line only when it has just arrived (`fresh`); one
    // already waiting when the board opened is simply there.
    <RevealContext.Provider value={{ animate: card.fresh }}>
      <div
        role="group"
        aria-label={`${title}: ${r.summary}`}
        tabIndex={-1}
        data-approval-open={open ? '' : undefined}
        className="cad-focus rounded-md focus:outline-none"
      >
        <CardShell
          accent={accent}
          icon={Lock}
          title={<span className="font-sans">{title}</span>}
          titleText={title}
          chip={chip}
        >
          {r.change !== null ? (
            <RequestRow first icon={ValueChangeIcon} name="Change" value={formatChange(r.change)} title={`${r.action}: ${formatChange(r.change)}`} />
          ) : (
            <RequestRow first icon={ValueChangeIcon} name="Action" value={r.action} />
          )}
          {r.dimension_id !== null && <RequestRow icon={DimensionIcon} name="Dimension" value={r.dimension_id} />}
          {r.drawing_id !== null ? (
            <RequestRow icon={DrawingSheetIcon} name="Drawing" value={r.drawing_id} />
          ) : (
            <RequestRow icon={DrawingSheetIcon} name="Where" value="design history" />
          )}
          <RequestRow
            icon={AgentIcon}
            name="Asked by"
            value={`${asker} · ${askedAt}`}
            title={`agent ${r.requested_by.agent}${r.requested_by.user_id ? `, for ${r.requested_by.user_id}` : ''}, at ${r.requested_at}`}
          />
          {r.summary.trim() !== '' && (
            <p className="mt-1.5 font-mono text-[11px] leading-snug text-foreground/90 [overflow-wrap:anywhere]">
              {r.summary}
            </p>
          )}
          {closed ? (
            <div className="mt-2 border-t border-border/60 pt-1.5 font-sans">
              <div role="status" className="flex items-center gap-1.5 text-[11px] leading-4 text-foreground/90">
                <span aria-hidden className="inline-flex shrink-0">
                  {card.result?.state === 'approved' || card.result?.state === 'used' ? (
                    <Check size={11} />
                  ) : card.result?.state === 'declined' ? (
                    <CircleSlash size={11} />
                  ) : (
                    <Clock size={11} />
                  )}
                </span>
                <span className="min-w-0 flex-1">{line}</span>
                <button
                  type="button"
                  onClick={() => onDismiss(r.id)}
                  className="cad-focus cad-row-hover inline-flex h-6 shrink-0 items-center rounded-sm px-1.5 font-sans text-[11px] text-muted-foreground hover:text-foreground"
                  aria-label={`Dismiss: ${line ?? 'closed approval request'}`}
                >
                  Dismiss
                </button>
              </div>
              {card.note !== '' && (
                <p className="mt-0.5 text-[11px] leading-snug text-muted-foreground [overflow-wrap:anywhere]">
                  Your note: {card.note}
                </p>
              )}
            </div>
          ) : (
            <div className="mt-2 flex flex-col gap-1.5 border-t border-border/60 pt-2 font-sans">
              <label htmlFor={noteId} className="text-[11px] text-muted-foreground">
                Note (optional)
              </label>
              <input
                id={noteId}
                type="text"
                value={note}
                disabled={!open}
                spellCheck={false}
                autoComplete="off"
                onChange={(e) => setNote(e.target.value)}
                className="cad-focus h-7 w-full rounded border border-border bg-transparent px-2 font-sans text-[11px] text-foreground disabled:opacity-60"
              />
              <div className="flex flex-wrap gap-1.5">
                <DecisionButton
                  label="Approve"
                  busyLabel="Approving…"
                  chosen={card.phase === 'sending' && card.decision === 'approve'}
                  disabled={!open}
                  onClick={() => onDecide(r.id, 'approve', note)}
                />
                <DecisionButton
                  label="Decline"
                  busyLabel="Declining…"
                  chosen={card.phase === 'sending' && card.decision === 'decline'}
                  disabled={!open}
                  onClick={() => onDecide(r.id, 'decline', note)}
                />
              </div>
              {card.phase === 'checking' && (
                <p className="text-[11px] leading-snug text-muted-foreground">
                  No longer in the pending list; asking the server what happened to it.
                </p>
              )}
              {card.error !== null && (
                <div role="alert" title={card.error.code ?? undefined} className="text-[11px] leading-snug">
                  <p className="text-red-700 dark:text-red-400 [overflow-wrap:anywhere]">
                    ✗ The decision did not go through: {card.error.text}
                  </p>
                  {card.error.hint !== null && (
                    <p className="mt-0.5 text-muted-foreground [overflow-wrap:anywhere]">{card.error.hint}</p>
                  )}
                </div>
              )}
            </div>
          )}
        </CardShell>
      </div>
    </RevealContext.Provider>
  )
}

/** Every approval request, newest first, plus anything the app could not
 *  read -- an agent waiting on a request nobody can see would be a stall
 *  nobody knows about. */
export function ApprovalStack({ board, onDecide, onDismiss, onSeen }: {
  board: ApprovalsBoard
  onDecide: (id: string, decision: Decision, note: string) => void
  onDismiss: (id: string) => void
  onSeen: (id: string) => void
}) {
  if (board.cards.length === 0 && board.unreadable.length === 0) return null
  const now = new Date()
  // A failing poll is said only where it qualifies something on screen: the
  // open cards may be out of date. With nothing shown there is nothing to
  // qualify (and a backend without these routes answers 404 every time).
  const stale = board.pollError !== null && board.cards.some((c) => c.phase !== 'resolved')
  return (
    <section aria-label="Approval requests">
      {stale && (
        <p role="status" className="my-1 font-sans text-[11px] leading-snug text-caution [overflow-wrap:anywhere]">
          ▲ Could not refresh the approval requests: {board.pollError}
        </p>
      )}
      {board.unreadable.length > 0 && (
        <div className="my-1 font-sans text-[11px] leading-snug text-caution">
          <p>
            ▲ {board.unreadable.length === 1 ? 'One approval request' : `${board.unreadable.length} approval requests`} the
            app could not read:
          </p>
          <ul className="mt-0.5 space-y-0.5 pl-3 font-mono text-muted-foreground [overflow-wrap:anywhere]">
            {board.unreadable.map((u) => (
              <li key={u}>{u}</li>
            ))}
          </ul>
        </div>
      )}
      {board.cards.map((card) => (
        <ApprovalCard
          key={card.request.id}
          card={card}
          now={now}
          onDecide={onDecide}
          onDismiss={onDismiss}
          onSeen={onSeen}
        />
      ))}
    </section>
  )
}

/** The count in the board's header: requests waiting on you, visible however
 *  far the board is scrolled. A click brings the first one into view. */
export function ApprovalCountBadge({ count, onShow }: { count: number; onShow: () => void }) {
  if (count === 0) return null
  const label = count === 1 ? '1 approval' : `${count} approvals`
  return (
    <button
      type="button"
      onClick={onShow}
      title="The agent is waiting on your approval: show the request"
      aria-label={`${label} waiting on you. Show.`}
      className="cad-focus cad-row-hover inline-flex h-6 shrink-0 items-center gap-1 rounded border border-caution-border px-1.5 font-sans text-[11px] font-medium text-caution hover:border-[var(--cad-hovered)]"
    >
      <span aria-hidden>▲</span>
      {label}
    </button>
  )
}
