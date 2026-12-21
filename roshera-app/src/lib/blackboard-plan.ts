import { cardKindFromLanguage, parseCard, stepTitleParts, type PlanCard, type PlanOp, type PlanStep } from './blackboard-cards.ts'
import { markOfSoundness, markOfStatus, isDoneMark, type StepMark } from './step-marks.ts'

/**
 * THE PLAN LINE (Blackboard round B3, 2026-12-21)
 * ===============================================
 * Varun's decision 5: "the agent states its plan as ONE editable plan line.
 * Its steps show dashed and fill as the server's step rows arrive." This
 * module reads a turn's rows of work and fills the plan's steps with them:
 *
 *   - a ROW is one fence, not one line: a step row, a certificate (a `check`)
 *     or a question (an `ask`). A cad_program writes several rows in one
 *     line, and each fills its own step;
 *   - only rows written AFTER the plan line count (the plan is about the work
 *     to come); a row no step names stays where it was written;
 *   - each row takes, in this order:
 *       1. the first open step with its op and the same value ("R5" fills
 *          "Fillet 4 corners R5" even if it arrives before the R6 retry);
 *       2. the step whose row was refused or failed, when this row is the same
 *          operation on the same thing (same op and title -- a retry): the
 *          old row is then REPLACED, drawn faded above the new one;
 *       3. the first open step with its op;
 *       4. a step the engineer skipped, with its op (the agent ran it anyway,
 *          and the board says so);
 *   - while the turn runs, the first step still open is the one ONGOING; a
 *     cancelled turn turns the steps it never reached to SKIPPED; a turn that
 *     ended normally leaves them dashed (to be taken up).
 *
 * The words of a row are the server's own (step_rows.ts: "Fillet 4 edges"),
 * the words of a plan step the agent's ("Fillet 4 bore rims"); they are
 * matched by op and value, never by reading the words. A plan step whose
 * work was done another way (holes cut as cylinders and a subtract) stays
 * dashed: the board does not guess.
 *
 * Pure, relative imports only: node's strip-types runner tests it.
 */

/** Rows' fences: the same grammar as `blackboard-line-state.ts`'s FENCE_RE. */
const FENCE_RE = /```\s*([^\s`\n]+)\n([\s\S]*?)```/g

/** One row of work in a turn: a fence that can fill a plan step. */
export interface WorkRow {
  /** `${lineId}\u0000${source}`: how a drawn card finds its own state. */
  key: string
  lineId: string
  /** The fence body exactly as the card renderer receives it. */
  source: string
  kind: 'step' | 'soundness' | 'choices'
  op: PlanOp
  title: string
  value?: string
  /** The row's own mark, from its status (or certificate, or question). */
  mark: StepMark
}

export const rowKey = (lineId: string, source: string) => `${lineId}\u0000${source}`

/** Every row of work in `lines`, in board order -- only those after the line
 *  `afterLineId` when one is given (the plan line). */
export function workRowsOf(
  lines: readonly { id: string; text: string }[],
  afterLineId: string | null = null,
): WorkRow[] {
  const out: WorkRow[] = []
  let started = afterLineId === null
  for (const line of lines) {
    if (!started) {
      if (line.id === afterLineId) started = true
      continue
    }
    for (const m of line.text.matchAll(FENCE_RE)) {
      const kind = cardKindFromLanguage(m[1])
      if (kind !== 'step' && kind !== 'soundness' && kind !== 'choices') continue
      const source = m[2].replace(/\n$/, '')
      const parsed = parseCard(kind, source)
      if (!parsed.ok) continue
      const key = rowKey(line.id, source)
      const c = parsed.card
      if (c.kind === 'step') {
        out.push({ key, lineId: line.id, source, kind: 'step', op: c.card.op, title: c.card.title, ...(c.card.value ? { value: c.card.value } : {}), mark: markOfStatus(c.card.status) })
      } else if (c.kind === 'soundness') {
        out.push({ key, lineId: line.id, source, kind: 'soundness', op: 'check', title: 'Check', mark: markOfSoundness(c.card.sound) })
      } else if (c.kind === 'choices') {
        out.push({ key, lineId: line.id, source, kind: 'choices', op: 'ask', title: c.card.question, mark: c.card.selected === undefined ? 'wait' : 'done' })
      }
    }
  }
  return out
}

export interface PlanSlot {
  index: number
  step: PlanStep
  mark: StepMark
  /** The row that fills this step now, or null while it is open. */
  row: WorkRow | null
  /** Earlier rows of this step that a retry replaced, oldest first. */
  replaced: WorkRow[]
}

export interface PlanMatch {
  slots: PlanSlot[]
  /** Every row drawn in a slot (filling or replaced) -> its slot index. */
  inSlot: Map<string, number>
  /** A replaced row's key -> the row that replaced it. */
  replacedBy: Map<string, WorkRow>
  /** Steps done or certified. */
  done: number
  /** Steps still in the plan (skipped steps are not counted). */
  total: number
}

const norm = (v: string | undefined) => (v ?? '').replace(/\s+/g, ' ').trim()
const isBad = (m: StepMark) => m === 'refused' || m === 'failed'

export function matchPlan(
  plan: PlanCard,
  rows: readonly WorkRow[],
  opts: { live: boolean; cancelled: boolean },
): PlanMatch {
  const slots: PlanSlot[] = plan.steps.map((step, index) => ({ index, step, mark: 'todo', row: null, replaced: [] }))
  const inSlot = new Map<string, number>()
  const replacedBy = new Map<string, WorkRow>()
  const open = (s: PlanSlot) => s.row === null
  for (const row of rows) {
    const sameOp = (s: PlanSlot) => s.step.op === row.op
    const valued = norm(row.value) !== ''
    const slot =
      slots.find((s) => open(s) && !s.step.skip && sameOp(s) && valued && norm(s.step.value) === norm(row.value)) ??
      [...slots].reverse().find((s) => s.row !== null && sameOp(s) && isBad(s.row.mark) && s.row.title === row.title) ??
      slots.find((s) => open(s) && !s.step.skip && sameOp(s)) ??
      slots.find((s) => open(s) && s.step.skip && sameOp(s))
    if (!slot) continue
    if (slot.row !== null) {
      slot.replaced.push(slot.row)
      replacedBy.set(slot.row.key, row)
    }
    slot.row = row
    inSlot.set(row.key, slot.index)
  }
  for (const s of slots) s.mark = s.row ? s.row.mark : s.step.skip ? 'skip' : 'todo'
  if (opts.cancelled && !opts.live) {
    for (const s of slots) if (s.mark === 'todo') s.mark = 'skip'
  } else if (opts.live && !slots.some((s) => s.mark === 'ongoing')) {
    const next = slots.find((s) => s.mark === 'todo')
    if (next) next.mark = 'ongoing'
  }
  return {
    slots,
    inSlot,
    replacedBy,
    done: slots.filter((s) => isDoneMark(s.mark)).length,
    total: slots.filter((s) => s.mark !== 'skip').length,
  }
}

/** Where "Do this next" puts a step: the first step not yet filled or skipped. */
export function firstOpenSlot(m: PlanMatch): number {
  const i = m.slots.findIndex((s) => s.row === null && !s.step.skip)
  return i === -1 ? m.slots.length : i
}

// ── Edits ───────────────────────────────────────────────────────────────

export type PlanEdit = 'next' | 'skip' | 'unskip' | 'up' | 'down' | 'remove'

/** The plan after one edit, or null when the edit changes nothing (already
 *  next, at an end, the last step). The plan given is never changed. */
export function editPlan(plan: PlanCard, index: number, edit: PlanEdit, firstOpen: number): PlanCard | null {
  const steps = plan.steps.map((s) => ({ ...s }))
  if (index < 0 || index >= steps.length) return null
  const unskip = (s: PlanStep): PlanStep => {
    const { skip: _skip, ...rest } = s
    return rest
  }
  switch (edit) {
    case 'next': {
      const to = Math.min(firstOpen, steps.length - 1)
      if (index === to && !steps[index].skip) return null
      const [s] = steps.splice(index, 1)
      steps.splice(index < to ? to - 1 : to, 0, unskip(s))
      return { steps }
    }
    case 'skip':
      if (steps[index].skip) return null
      steps[index] = { ...steps[index], skip: true }
      return { steps }
    case 'unskip':
      if (!steps[index].skip) return null
      steps[index] = unskip(steps[index])
      return { steps }
    case 'up':
    case 'down': {
      const j = edit === 'up' ? index - 1 : index + 1
      if (j < 0 || j >= steps.length) return null
      ;[steps[index], steps[j]] = [steps[j], steps[index]]
      return { steps }
    }
    case 'remove':
      if (steps.length <= 1) return null
      steps.splice(index, 1)
      return { steps }
  }
}

/** How a plan step reads in a message: its title and value. */
export const stepLabel = (s: PlanStep) => (s.value ? `${s.title} ${s.value}` : s.title)

/** What the agent is told when the engineer edits the plan (plain words). */
export function planEditMessage(plan: PlanCard, index: number, edit: PlanEdit): string {
  const label = `"${stepLabel(plan.steps[index])}"`
  const said = {
    next: `do ${label} next.`,
    skip: `skip ${label}.`,
    unskip: `put ${label} back in the plan.`,
    up: `${label} moved up, to step ${index}.`,
    down: `${label} moved down, to step ${index + 2}.`,
    remove: `${label} removed from the plan.`,
  }[edit]
  return `Plan change: ${said} The plan line on the board is updated; follow it from here.`
}

/** `text` with the plan fence whose body is exactly `source` rewritten to
 *  `plan`, or null when that fence is not there verbatim (the line changed
 *  since it was drawn): never guess which fence to rewrite. */
export function replacePlanFence(text: string, source: string, plan: PlanCard): string | null {
  const open = '```roshera:plan\n'
  let from = 0
  for (;;) {
    const at = text.indexOf(open + source, from)
    if (at === -1) return null
    const bodyEnd = at + open.length + source.length
    const rest = text.slice(bodyEnd)
    const close = /^\n?```/.exec(rest)
    if (close) {
      return text.slice(0, at) + open + JSON.stringify(plan) + '\n```' + rest.slice(close[0].length)
    }
    from = at + 1
  }
}

/** The text with every plan fence taken out (the plan is drawn by the turn). */
export function withoutPlanFence(text: string): string {
  return text.replace(/```roshera:plan\n[\s\S]*?```/g, '').replace(/\n{3,}/g, '\n\n').trim()
}

/** The plan fence's body in `text`, or null. */
export function planSourceIn(text: string): string | null {
  for (const m of text.matchAll(FENCE_RE)) {
    if (cardKindFromLanguage(m[1]) === 'plan') return m[2].replace(/\n$/, '')
  }
  return null
}

/** `text` without the row fences whose keys (on line `lineId`) are in
 *  `drawn` -- the rows a plan draws in its slots. Display only. */
export function withoutRows(text: string, lineId: string, drawn: ReadonlySet<string>): string {
  let changed = false
  const out = text.replace(FENCE_RE, (whole, lang: string, body: string) => {
    const kind = cardKindFromLanguage(lang)
    if (kind !== 'step' && kind !== 'soundness' && kind !== 'choices') return whole
    if (!drawn.has(rowKey(lineId, body.replace(/\n$/, '')))) return whole
    changed = true
    return ''
  })
  return changed ? out.replace(/\n{3,}/g, '\n\n').trim() : text
}

/**
 * The plan's words for what a filled step acted on ("4 bore rims", "plate
 * block"), shown grey beside the row's own verb and value. The verb and the
 * value are the server's (checked); these are names the agent gave, which
 * claim no measurement. When the plan's verb is the row's verb, its object
 * words; otherwise its whole title names the thing. Null when there are none.
 */
export function planObjectWords(step: PlanStep, rowTitle: string): string | null {
  const base = (verb: string) => verb.replace(/\s*×\s?\d+$/, '').toLowerCase()
  const plan = stepTitleParts(step.title)
  const row = stepTitleParts(rowTitle)
  const words = base(plan.verb) === base(row.verb) ? plan.object : step.title.charAt(0).toLowerCase() + step.title.slice(1)
  return words.trim().length > 0 ? words.trim() : null
}
