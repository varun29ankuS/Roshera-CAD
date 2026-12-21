import { stepTitleParts } from './blackboard-cards.ts'

/**
 * RIGHT-CLICK ON A ROW (Blackboard round B3, 2026-12-21)
 * ======================================================
 * Varun 12-21: "right clicks on the right as well". Every row kind has its
 * own short menu (states.html part 3), drawn by the app's one context menu
 * (`components/ui/context-menu.tsx`). This is the menu as data, so its rules
 * are tested:
 *   - an item that needs something the row does not carry stays in the
 *     menu, greyed, and its tooltip says what is missing (a timeline step --
 *     every operation's result carries one since round R, 2026-12-22, but
 *     older rows do not; a certificate id, likewise; undoing back to a
 *     chosen step, which the server cannot do yet);
 *   - a key is shown only where it is bound, and `menuKey` is that binding
 *     (inside the open menu: the menu has the focus while it is open);
 *   - a plan edit that would change nothing (move the top step up) is greyed.
 * The words are plain: what the engineer does, not how the app does it.
 *
 * Pure, relative imports only: node's strip-types runner tests it.
 */

export type RowMenuKind =
  | 'done'
  | 'refused'
  | 'failed'
  | 'unsure'
  | 'ongoing'
  | 'planned'
  | 'skipped'
  | 'replaced'
  | 'undone'
  | 'cert'
  | 'question'

export type MenuAction =
  | 'show-step'
  | 'edit-step'
  | 'undo-to'
  | 'copy-value'
  | 'ask-why'
  | 'retry'
  | 'open-detail'
  | 'dismiss'
  | 'go-to-replacement'
  | 'stop'
  | 'plan-next'
  | 'plan-skip'
  | 'plan-unskip'
  | 'plan-up'
  | 'plan-down'
  | 'plan-remove'
  | 'open-check'
  | 'copy-cert'
  | 'ask-back'
  | `answer:${number}`

export interface MenuItem {
  id: MenuAction
  label: string
  enabled: boolean
  /** Why a greyed item is greyed (its tooltip). */
  why?: string
  /** The key that runs it while the menu is open; only on enabled items. */
  shortcut?: string
  danger?: boolean
  /** Draw a separator above this item. */
  rule?: boolean
}

export interface RowMenuInput {
  kind: RowMenuKind
  title: string
  value?: string
  /** The row opens to more (a detail, a reason, a table). */
  hasDetail: boolean
  /** The timeline step the operation made, when the server sent it. */
  sequence?: number
  /** Whether the timeline names an editable feature at that step. */
  feature?: 'looking' | 'found' | 'none'
  /** Refused rows: the value to retry at, read from the refusal (`retryValue`). */
  retry?: string | null
  /** A turn is running that Stop would end. */
  canStop?: boolean
  /** Planned rows: where the step is in its plan. */
  plan?: { index: number; length: number; firstOpen: number }
  /** Questions: the option labels, and whether it is answered. */
  options?: readonly string[]
  answered?: boolean
  /** Certified checks: the certificate's id (a content hash), when it carries one. */
  certificateId?: string
}

const NO_STEP = 'This row carries no timeline step (written before the server sent steps, or the operation recorded none), so the board cannot find it in the timeline.'
const NO_UNDO_TO = 'The server can undo one step at a time, not back to a chosen step yet.'
const NO_CERT_ID = 'This check carries no certificate id (written before certificates carried one).'

function header(title: string, value?: string): string {
  const { verb, object } = stepTitleParts(title)
  return [verb, object, value].filter((s): s is string => s !== undefined && s.length > 0).join(' · ')
}

/** "Retry at R4.2": the limit the refusal itself names (`r_max = 4.2 mm`,
 *  `≤ 4.2mm (r_max)`), in the row value's own letter. Null when no labelled
 *  limit is there -- a number is never invented. */
export function retryValue(text: string, value?: string): string | null {
  const m = /r_max\s*=\s*(\d+(?:\.\d+)?)/.exec(text) ?? /≤\s*(\d+(?:\.\d+)?)\s*mm\s*\(r_max\)/.exec(text)
  if (!m) return null
  const letter = /^[A-Za-z]+(?=\d)/.exec(value ?? '')?.[0]
  return letter ? `${letter}${m[1]}` : `${m[1]} mm`
}

/** What "Ask why" puts in the box. */
export function askWhyText(title: string, value?: string): string {
  return value ? `Why ${value} for "${title}"?` : `Why "${title}"?`
}

function stepItems(i: RowMenuInput): MenuItem[] {
  const has = i.sequence !== undefined
  const edit: MenuItem = !has
    ? { id: 'edit-step', label: 'Edit this step', enabled: false, why: NO_STEP }
    : i.feature === 'found'
      ? { id: 'edit-step', label: 'Edit this step', enabled: true }
      : i.feature === 'none'
        ? { id: 'edit-step', label: 'Edit this step', enabled: false, why: 'This step is not a feature you can edit from here.' }
        : { id: 'edit-step', label: 'Edit this step', enabled: false, why: 'Looking up this step in the timeline…' }
  return [
    { id: 'show-step', label: 'Show the part at this step', enabled: has, ...(has ? {} : { why: NO_STEP }) },
    edit,
    { id: 'undo-to', label: 'Undo back to here', enabled: false, why: has ? NO_UNDO_TO : NO_STEP },
  ]
}

function valueItems(i: RowMenuInput, rule: boolean): MenuItem[] {
  const out: MenuItem[] = []
  if (i.value) out.push({ id: 'copy-value', label: `Copy the value ${i.value}`, enabled: true, shortcut: 'Ctrl+C', rule })
  out.push({ id: 'ask-why', label: 'Ask why', enabled: true, rule: rule && !i.value })
  return out
}

function detailItem(label: string, i: RowMenuInput): MenuItem {
  return { id: 'open-detail', label, enabled: i.hasDetail, ...(i.hasDetail ? {} : { why: 'This row has nothing more to show.' }) }
}

function planItems(i: RowMenuInput, skipped: boolean): MenuItem[] {
  const p = i.plan ?? { index: 0, length: 1, firstOpen: 0 }
  const first = p.index === 0
  const last = p.index === p.length - 1
  const only = p.length <= 1
  const items: MenuItem[] = skipped
    ? [{ id: 'plan-unskip', label: 'Put back in the plan', enabled: true }]
    : [
        p.index === p.firstOpen
          ? { id: 'plan-next', label: 'Do this next', enabled: false, why: 'This is already the next step.' }
          : { id: 'plan-next', label: 'Do this next', enabled: true },
        { id: 'plan-skip', label: 'Skip', enabled: true },
      ]
  items.push(
    first
      ? { id: 'plan-up', label: 'Move up', enabled: false, why: 'This is the first step.', rule: true }
      : { id: 'plan-up', label: 'Move up', enabled: true, shortcut: 'Alt+↑', rule: true },
    last
      ? { id: 'plan-down', label: 'Move down', enabled: false, why: 'This is the last step.' }
      : { id: 'plan-down', label: 'Move down', enabled: true, shortcut: 'Alt+↓' },
    only
      ? { id: 'plan-remove', label: 'Remove from plan', enabled: false, danger: true, why: 'A plan keeps at least one step; delete the plan line instead.', rule: true }
      : { id: 'plan-remove', label: 'Remove from plan', enabled: true, danger: true, shortcut: 'Del', rule: true },
  )
  return items
}

export function rowMenu(i: RowMenuInput): { header: string; items: MenuItem[] } {
  const head = i.kind === 'question' ? i.title : header(i.title, i.value)
  switch (i.kind) {
    case 'done':
      return { header: head, items: [...stepItems(i), ...valueItems(i, true)] }
    case 'undone':
      return { header: head, items: [...stepItems(i), ...valueItems(i, true)] }
    case 'refused':
      return {
        header: head,
        items: [
          { id: 'retry', label: i.retry ? `Retry at ${i.retry}` : 'Ask to retry', enabled: true },
          detailItem('Why was it refused', i),
          { id: 'dismiss', label: 'Dismiss', enabled: true, rule: true },
        ],
      }
    case 'failed':
      return { header: head, items: [detailItem('Why it failed', i), { id: 'ask-why', label: 'Ask about this', enabled: true }, ...stepItems(i).map((x, n) => (n === 0 ? { ...x, rule: true } : x))] }
    case 'unsure':
      return { header: head, items: [detailItem('What to look at', i), ...valueItems(i, false), ...stepItems(i).map((x, n) => (n === 0 ? { ...x, rule: true } : x))] }
    case 'replaced':
      return {
        header: head,
        items: [{ id: 'go-to-replacement', label: 'Go to the row that replaced it', enabled: true }, detailItem('Why was it refused', i), { id: 'ask-why', label: 'Ask why', enabled: true }],
      }
    case 'ongoing': {
      const stop: MenuItem = i.canStop
        ? { id: 'stop', label: 'Stop', enabled: true }
        : { id: 'stop', label: 'Stop', enabled: false, why: 'Nothing is running now.' }
      return { header: `Running · ${head}`, items: i.plan ? [stop, ...planItems(i, false).slice(1)] : [stop] }
    }
    case 'planned':
      return { header: `Planned · ${head}`, items: planItems(i, false) }
    case 'skipped':
      return { header: `Skipped · ${head}`, items: planItems(i, true) }
    case 'cert':
      return {
        header: head,
        items: [
          { id: 'open-check', label: 'Open the full check', enabled: true },
          i.certificateId
            ? { id: 'copy-cert', label: 'Copy certificate id', enabled: true }
            : { id: 'copy-cert', label: 'Copy certificate id', enabled: false, why: NO_CERT_ID },
        ],
      }
    case 'question': {
      const answers: MenuItem[] = (i.options ?? []).map((label, n) =>
        i.answered
          ? { id: `answer:${n}` as const, label, enabled: false, why: 'Already answered.' }
          : n < 9
            ? { id: `answer:${n}` as const, label, enabled: true, shortcut: String(n + 1) }
            : { id: `answer:${n}` as const, label, enabled: true },
      )
      return { header: head, items: [...answers, { id: 'ask-back', label: 'Ask a question back', enabled: true, rule: answers.length > 0 }] }
    }
  }
}

/** The action a key runs inside the open menu, or null. Only enabled items
 *  with a shown shortcut answer: a key never does what the menu does not say. */
export function menuKey(
  items: readonly MenuItem[],
  e: { key: string; altKey: boolean; ctrlKey: boolean; metaKey: boolean },
): MenuAction | null {
  const want = (id: MenuAction) => {
    const it = items.find((x) => x.id === id)
    return it && it.enabled && it.shortcut ? id : null
  }
  if (e.altKey && !e.ctrlKey && e.key === 'ArrowUp') return want('plan-up')
  if (e.altKey && !e.ctrlKey && e.key === 'ArrowDown') return want('plan-down')
  if (e.altKey || e.metaKey) return null
  if (e.ctrlKey) return e.key.toLowerCase() === 'c' ? want('copy-value') : null
  if (e.key === 'Delete') return want('plan-remove')
  if (/^[1-9]$/.test(e.key)) return want(`answer:${Number(e.key) - 1}`)
  return null
}
