import type { BlackboardLine } from '../stores/blackboard-store.ts'
import { isBuildStepLine } from './blackboard-groups.ts'
import { cardsInText } from './blackboard-line-state.ts'
import { isRunLive, turnEvidence, type TurnEvidence } from './turn-evidence.ts'
import type { PlanCard, StepCard } from './blackboard-cards.ts'
import type { BlackboardGroup } from './blackboard-groups.ts'
import { matchPlan, planSourceIn, workRowsOf, type PlanMatch } from './blackboard-plan.ts'
import { parseCard } from './blackboard-cards.ts'
import type { StepMark } from './step-marks.ts'

/**
 * TURNS -- one header per piece of work (Blackboard round B1, 2026-12-21)
 * =======================================================================
 * Varun 12-21: the board "doesnt need the amount of text"; it should show
 * "each line of work that is executed ... with limited text", like Devin.
 * So each agent turn (the run of non-user lines between two user lines, the
 * same boundary `turn-evidence.ts` uses) opens with ONE header row:
 *
 *   6 steps · 1 refused · 1 question · 38 s      ✓ sound  ✓ part sound
 *
 * The counts are read from the lines, never guessed:
 *   - steps: the turn's ```roshera:step``` rows; a turn written before rows
 *     existed (every stored turn up to B1) counts its kernel "Created ..."
 *     echoes instead, which is what its build strip already shows;
 *   - refused: refused step rows plus the turn's refusal cards and "Server
 *     refused" lines (one row per operation, so they never count one twice);
 *   - failed: failed step rows;
 *   - questions: question cards not yet answered;
 *   - time: first to last line of the turn, shown only from one second up.
 * The verdict marks are the turn's evidence (turn-evidence.ts), moved from
 * the turn's foot into its header.
 *
 * Pure, relative imports only: node's strip-types runner tests it.
 */

export interface TurnSummary {
  steps: number
  refused: number
  failed: number
  questions: number
  /** Whole seconds from the turn's first line to its last; null under 1 s. */
  seconds: number | null
  /** The part the turn ended on (its last part card or step row naming one). */
  partId: number | null
  /** The steps were counted from step rows (false: from kernel echoes). */
  fromRows: boolean
}

/** A turn's plan line and how far its rows have filled it (round B3). */
export interface TurnPlan {
  lineId: string
  /** The plan fence's body, exactly as drawn (edits rewrite only this fence). */
  source: string
  card: PlanCard
  match: PlanMatch
}

/** What a drawn row shows (round B3): its mark, and the row that replaced it. */
export interface RowState {
  mark: StepMark
  /** A replaced row: the value (or title) of the row that replaced it. */
  replacedBy?: string
  /** The replacing row's key, for "Go to the row that replaced it". */
  replacedByKey?: string
}

export interface TurnView {
  /** Line ids in board order. */
  lineIds: string[]
  firstLineId: string
  summary: TurnSummary
  evidence: TurnEvidence
  /** The newest turn that names a part: only its header and Part card draw the
   *  part, since the viewport holds the part as it is NOW -- an older turn's
   *  card would show today's shape beside that turn's numbers. */
  latest: boolean
  /** The turn is still running (its line is streaming, or the agent is busy
   *  and this is the last turn): the ongoing mark moves only then. */
  live: boolean
  /** The turn's plan (its last plan line), or null: no plan, no to-do. */
  plan: TurnPlan | null
  /** Earlier plan lines of this turn, superseded by `plan`. */
  supersededPlans: Set<string>
  /** Every row of work in the turn, by row key (`rowKey`), with its mark. */
  rows: Map<string, RowState>
  /** Rows drawn in the plan's slots, so not again where they were written. */
  drawnInPlan: Set<string>
  /** The turn's own lines, in board order (a plan slot draws its row inside
   *  the row's own line, which may sit in another checkpoint section). */
  run: BlackboardLine[]
}

export function summarizeTurn(run: readonly BlackboardLine[], evidence: TurnEvidence): TurnSummary {
  const steps: StepCard[] = []
  let echoes = 0
  let questions = 0
  let partId: number | null = null
  for (const line of run) {
    if (isBuildStepLine(line)) echoes += 1
    for (const card of cardsInText(line.text)) {
      if (card.kind === 'step') {
        steps.push(card.card)
        if (card.card.part_id !== undefined) partId = card.card.part_id
      } else if (card.kind === 'choices' && card.card.selected === undefined) {
        questions += 1
      } else if (card.kind === 'part' && card.card.part_id != null) {
        partId = card.card.part_id
      }
    }
  }
  const fromRows = steps.length > 0
  // One row per operation (the policy): a refused operation is EITHER a
  // refused step row OR its refusal card, never both, so the two add up.
  const refused =
    steps.filter((s) => s.status === 'refused').length +
    evidence.marks.filter((m) => m.source === 'refusal' || m.source === 'server-refusal').length
  const failed = fromRows ? steps.filter((s) => s.status === 'failed').length : 0
  const span = run.length > 1 ? run[run.length - 1].createdAt - run[0].createdAt : 0
  return {
    steps: fromRows ? steps.length : echoes,
    refused,
    failed,
    questions,
    seconds: span >= 1000 ? Math.round(span / 1000) : null,
    partId,
    fromRows,
  }
}

/** Whether a turn has anything a header would say: prose-only turns get none. */
export function turnHasHeader(t: TurnView): boolean {
  const s = t.summary
  return t.plan !== null || s.steps > 0 || s.questions > 0 || s.refused > 0 || t.evidence.marks.length > 0
}

/** The turn's plan, rows and marks (round B3). No plan: every row keeps the
 *  mark of its own status, nothing is hidden and nothing is inferred. */
function planView(run: readonly BlackboardLine[], live: boolean): Pick<TurnView, 'plan' | 'supersededPlans' | 'rows' | 'drawnInPlan'> {
  const plans = run.filter((l) => planSourceIn(l.text) !== null)
  const last = plans.length > 0 ? plans[plans.length - 1] : null
  const rows = new Map<string, RowState>()
  for (const r of workRowsOf(run)) rows.set(r.key, { mark: r.mark })
  const supersededPlans = new Set(plans.slice(0, -1).map((l) => l.id))
  let plan: TurnPlan | null = null
  if (last) {
    const source = planSourceIn(last.text) as string
    const parsed = parseCard('plan', source)
    if (parsed.ok && parsed.card.kind === 'plan') {
      const lastAgent = [...run].reverse().find((l) => l.author === 'agent')
      const cancelled = lastAgent?.turnStatus === 'cancelled'
      const match = matchPlan(parsed.card.card, workRowsOf(run, last.id), { live, cancelled })
      plan = { lineId: last.id, source, card: parsed.card.card, match }
      for (const [oldKey, by] of match.replacedBy) {
        rows.set(oldKey, { mark: 'replaced', replacedBy: by.value ?? by.title, replacedByKey: by.key })
      }
    }
  }
  return { plan, supersededPlans, rows, drawnInPlan: new Set(plan ? plan.match.inSlot.keys() : []) }
}

/** Every turn on the board, keyed by its first line (where the header goes). */
export function turnsByFirstLine(
  lines: readonly BlackboardLine[],
  streamingLineId: string | null = null,
  /** The agent is busy (the store's `isProcessing`): the last turn is live. */
  processing = false,
): Map<string, TurnView> {
  const byId = new Map(lines.map((l) => [l.id, l]))
  const all = turnEvidence(lines, streamingLineId, processing)
  const out = new Map<string, TurnView>()
  all.forEach((evidence) => {
    const run = evidence.lineIds.map((id) => byId.get(id)).filter((l): l is BlackboardLine => l !== undefined)
    if (run.length === 0) return
    const live = isRunLive(run, lines, streamingLineId, processing)
    const view: TurnView = {
      lineIds: evidence.lineIds,
      firstLineId: run[0].id,
      summary: summarizeTurn(run, evidence),
      evidence,
      latest: false,
      live,
      ...planView(run, live),
      run,
    }
    out.set(run[0].id, view)
  })
  // The newest turn that ended on a part: only it can show the part as the
  // viewport holds it now. A later prose-only turn does not take that away.
  const newest = [...out.values()].reverse().find((t) => t.summary.partId !== null)
  if (newest) newest.latest = true
  return out
}

/** The header's words: "6 steps · 1 refused · 1 question · 38 s". With a
 *  plan (round B3) the count is the plan's: "3 of 6", and before any row has
 *  arrived, "plan, 6 steps". */
export function turnHeadline(s: TurnSummary, plan: TurnPlan | null = null): { text: string; tone: 'plain' | 'warn' | 'fail' | 'ask' }[] {
  const out: { text: string; tone: 'plain' | 'warn' | 'fail' | 'ask' }[] = []
  if (plan) {
    const m = plan.match
    out.push({ text: `${m.done} of ${m.total}`, tone: 'plain' })
    if (m.inSlot.size === 0) out.push({ text: `plan, ${m.slots.length} ${m.slots.length === 1 ? 'step' : 'steps'}`, tone: 'plain' })
    const skipped = m.slots.length - m.total
    if (skipped > 0) out.push({ text: `${skipped} skipped`, tone: 'plain' })
  } else if (s.steps > 0) out.push({ text: `${s.steps} ${s.steps === 1 ? 'step' : 'steps'}`, tone: 'plain' })
  if (s.failed > 0) out.push({ text: `${s.failed} failed`, tone: 'fail' })
  if (s.refused > 0) out.push({ text: `${s.refused} refused`, tone: 'warn' })
  if (s.questions > 0) out.push({ text: `${s.questions} ${s.questions === 1 ? 'question' : 'questions'}`, tone: 'ask' })
  if (s.seconds !== null) out.push({ text: s.seconds < 60 ? `${s.seconds} s` : `${Math.floor(s.seconds / 60)} min ${s.seconds % 60} s`, tone: 'plain' })
  return out
}

// ── Step-only lines ───────────────────────────────────────────────────

const STEP_ONLY_RE = /^(?:\s*```roshera:step\n[\s\S]*?```\s*)+$/
const SOUNDNESS_ONLY_RE = /^\s*```roshera:soundness\n[\s\S]*?```\s*$/

/** A line that is nothing but rows of the work log -- step rows, or a SOUND
 *  certificate (which reads as one "Check" row) -- is drawn as the rows
 *  alone, with no author marker, so a turn's work reads as one log. An
 *  unsound or partial certificate is not a row: it stays a card. */
export function isStepOnlyLine(text: string): boolean {
  if (STEP_ONLY_RE.test(text)) return true
  if (!SOUNDNESS_ONLY_RE.test(text)) return false
  const cards = cardsInText(text)
  return cards.length === 1 && cards[0].kind === 'soundness' && cards[0].card.sound === true
}

// ── The agent's own words: a lead, and the working behind it ──────────

/** Sentence ends outside $...$ math: ". " / "! " / "? " before a capital,
 *  a digit, a bracket or a math opener. "8.6 mm" never splits (no space). */
function sentenceEnds(p: string): number[] {
  const ends: number[] = []
  let inMath = false
  for (let i = 0; i < p.length; i++) {
    const c = p[i]
    if (c === '\\') {
      i += 1
      continue
    }
    if (c === '$') {
      inMath = !inMath
      continue
    }
    if (inMath) continue
    if ((c === '.' || c === '!' || c === '?') && /\s/.test(p[i + 1] ?? '') && /[A-Z0-9($\\]/.test(p.slice(i + 1).trimStart()[0] ?? '')) {
      ends.push(i + 1)
    }
  }
  return ends
}

/**
 * Split an agent's prose into the lead the board shows and the working it
 * folds behind "show working": the first paragraph's first two sentences are
 * the lead; the rest of that paragraph and every later paragraph is the
 * working. `working` is null when there is nothing to fold. A line that is
 * not plain prose up front -- a card, display math, a list, a table, a
 * heading -- is never split: it is shown whole.
 */
export function splitWorking(text: string): { lead: string; working: string | null } {
  const t = text.trim()
  // A card is evidence and an "Option A:" list is a question: neither is
  // ever folded away, so a line holding one is shown whole.
  if (t.includes('```') || /^Option\s+[A-Za-z0-9]+:/m.test(t)) return { lead: t, working: null }
  const para = /\n\s*\n/.exec(t)
  const first = para ? t.slice(0, para.index) : t
  const rest = para ? t.slice(para.index + para[0].length).trim() : ''
  if (/^(```|\$\$|[-*+] |\d+\. |#|\||>)/.test(first) || first.includes('\n')) return { lead: t, working: null }
  const ends = sentenceEnds(first)
  let lead = first
  let tail = ''
  if (ends.length >= 2) {
    lead = first.slice(0, ends[1]).trim()
    tail = first.slice(ends[1]).trim()
  }
  const working = [tail, rest].filter((s) => s.length > 0).join('\n\n')
  return working.length > 0 ? { lead, working } : { lead: t, working: null }
}

// ── What the section draws, in order ──────────────────────────────────

export type BoardItem =
  | { kind: 'header'; turn: TurnView }
  | { kind: 'group'; group: BlackboardGroup }
  /** A turn's kernel "Created ..." echoes, folded into one quiet row at the
   *  turn's end because its step rows already show the same operations. */
  | { kind: 'log'; lines: BlackboardLine[]; turn: TurnView }

const groupLines = (g: BlackboardGroup): BlackboardLine[] => (g.kind === 'line' ? [g.line] : g.lines)

/**
 * The section's groups with each turn's header put before its first line,
 * and -- only in a turn that has step rows -- its kernel echoes taken out of
 * the flow and drawn once, folded, after the turn's last line in this
 * section. The echoes carry no id that would tie one to its row (their text
 * is "Created **name** -- size"), so they are folded by turn, never matched
 * and never dropped: every line comes out exactly once. A turn with no step
 * rows (every turn stored before B1) is drawn as it always was.
 */
export function boardItems(groups: readonly BlackboardGroup[], turns: ReadonlyMap<string, TurnView>): BoardItem[] {
  const turnOf = new Map<string, TurnView>()
  for (const t of turns.values()) for (const id of t.lineIds) turnOf.set(id, t)
  const lastIndex = new Map<TurnView, number>()
  groups.forEach((g, i) => {
    for (const l of groupLines(g)) {
      const t = turnOf.get(l.id)
      if (t) lastIndex.set(t, i)
    }
  })
  const folding = (t: TurnView | undefined) => t !== undefined && t.summary.fromRows
  const pending = new Map<TurnView, BlackboardLine[]>()
  const out: BoardItem[] = []
  groups.forEach((g, i) => {
    const ls = groupLines(g)
    for (const l of ls) {
      const t = turns.get(l.id)
      if (t && turnHasHeader(t)) out.push({ kind: 'header', turn: t })
    }
    const t = turnOf.get(ls[0].id)
    const echoes = g.kind === 'build-strip' || isBuildStepLine(g.line)
    if (echoes && folding(t) && t) {
      pending.set(t, [...(pending.get(t) ?? []), ...ls])
    } else {
      out.push({ kind: 'group', group: g })
    }
    for (const [turn, lines] of pending) {
      if (lastIndex.get(turn) === i) {
        out.push({ kind: 'log', lines, turn })
        pending.delete(turn)
      }
    }
  })
  return out
}
