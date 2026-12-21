import { ShieldCheck } from '@/components/ui/icons'
import { StateMark } from './cards/StateMark'
import type { StepMark } from '@/lib/step-marks'
import { cn } from '@/lib/utils'
import type { LineVerdict } from '@/lib/blackboard-line-state'
import type { EvidenceMark, TurnEvidence } from '@/lib/turn-evidence'

/**
 * TURN EVIDENCE STRIP
 * ===================
 * Drawn in the header of every agent turn that carries kernel evidence or
 * built geometry (`lib/turn-evidence.ts`, `TurnHeader.tsx`; it sat after the
 * turn's last line until round B1): the kernel's answer to the turn,
 * readable without reading the turn.
 *
 *   ─ Check  ✓ sound  ✗ GD&T out of spec  ⊘ refused
 *
 * One glyph + word per verdict-carrying card, in the order written, in the
 * same emerald / red / amber vocabulary `cards/card-chrome.tsx`'s `Claim`
 * uses. The left rule takes the turn's WORST verdict, so a turn whose last
 * certificate failed can never read clean. No counts: the words are the
 * record, and numbers live in the status bar.
 *
 * Each mark is a button that brings its card's own line into view, so the
 * evidence opens where it was written rather than being copied here.
 * No background: the strip is a rule and a row of words on the board, not
 * another surface over the viewport.
 */

const RULE: Record<LineVerdict, string> = {
  pass: 'border-l-emerald-500/70',
  fail: 'border-l-red-500/80',
  inconclusive: 'border-l-caution-border',
}

const MARK: Record<LineVerdict, string> = {
  pass: 'text-emerald-700 dark:text-emerald-300',
  fail: 'text-red-700 dark:text-red-300 font-medium',
  inconclusive: 'text-caution',
}

/** The turn's evidence in the board's state marks (round B3): a certificate
 *  is the green stamp, a proven failure the red cross, a refusal the amber
 *  no-entry, anything else undecided the blue eye ("have a look"). */
function markOf(mark: EvidenceMark): StepMark {
  if (mark.verdict === 'pass') return 'cert'
  if (mark.verdict === 'fail') return 'failed'
  return mark.source === 'refusal' || mark.source === 'server-refusal' ? 'refused' : 'unsure'
}

const UNDECIDED_TONE = 'text-sky-700 dark:text-sky-300'

const VERDICT_WORD: Record<LineVerdict, string> = {
  pass: 'certified',
  fail: 'failed',
  inconclusive: 'not decided',
}

/** Bring a line into view: the line itself, or — when it is folded into a
 *  collapsed build strip — the strip standing in for it. Ids are
 *  store-minted, but escaped anyway: the selector must never be built from
 *  text it cannot vouch for. */
function revealLine(lineId: string): void {
  const id = CSS.escape(lineId)
  const el =
    document.querySelector<HTMLElement>(`[data-line-id="${id}"]`) ??
    document.querySelector<HTMLElement>(`[data-line-ids~="${id}"]`)
  el?.scrollIntoView({ block: 'nearest', behavior: 'smooth' })
}

function Mark({ mark }: { mark: EvidenceMark }) {
  return (
    <button
      type="button"
      onClick={() => revealLine(mark.lineId)}
      className={cn(
        'cad-focus inline-flex items-center gap-1 rounded px-1 py-[1px] leading-none hover:bg-accent',
        mark.verdict === 'inconclusive' && markOf(mark) === 'unsure' ? UNDECIDED_TONE : MARK[mark.verdict],
      )}
      title={mark.source === 'uncertified' ? 'Geometry was built this turn, but no soundness certificate reached the board. Show the last build step.' : 'Show this evidence'}
    >
      <StateMark mark={markOf(mark)} size={11} heavy label={false} />
      {mark.word}
    </button>
  )
}

export function TurnEvidenceStrip({ evidence }: { evidence: TurnEvidence }) {
  if (evidence.verdict === null) return null
  const summary = evidence.marks.map((m) => m.word).join(', ')
  // In the turn's header (round B1, 2026-12-21): the verdict sits where the
  // turn starts, beside its counts, instead of at its foot.
  return (
    <span
      role="group"
      aria-label={`Check for this turn, ${VERDICT_WORD[evidence.verdict]}: ${summary}`}
      className={cn(
        'inline-flex flex-wrap items-center gap-x-0.5 gap-y-1 border-l-2 pl-1.5 text-[11px]',
        // The rule takes the colour of the marks it heads: amber only when a
        // refusal is among them, blue when the undecided ones ask for a look.
        evidence.verdict === 'inconclusive' && !evidence.marks.some((m) => markOf(m) === 'refused') ? 'border-l-sky-500/70' : RULE[evidence.verdict],
      )}
    >
      <ShieldCheck size={11} className="mr-0.5 shrink-0 text-muted-foreground" aria-hidden />
      {evidence.marks.map((m, i) => (
        <Mark key={`${m.lineId}-${i}`} mark={m} />
      ))}
    </span>
  )
}
