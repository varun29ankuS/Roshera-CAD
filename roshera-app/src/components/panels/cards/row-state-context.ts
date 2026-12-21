import { createContext, useContext, useSyncExternalStore } from 'react'
import type { RowState, TurnPlan, TurnView } from '@/lib/blackboard-turns'
import { rowKey } from '@/lib/blackboard-plan'
import type { BlackboardLine } from '@/stores/blackboard-store'

/**
 * Where a drawn row reads its STATE MARK and its plan (round B3, 2026-12-21).
 *
 * A row's mark is derived per turn (`lib/blackboard-turns.ts`): a refused row
 * that a retry replaced is "replaced", a sound certificate is the stamp. The
 * section provides each line's scope; a card finds its own state by its fence
 * body (`rowKey(lineId, source)`). No scope (a card drawn outside a turn): the
 * row shows the mark of its own status.
 */
export interface RowScope {
  lineId: string
  turn: TurnView | null
  /** A plan slot can say more than the turn: "this row is the one running now". */
  slot?: {
    now: boolean
    /** The plan's name for what the step acted on ("4 bore rims"), shown grey
     *  in place of the row's own object words; null: the row's own words. */
    planWords?: string | null
  }
}

export const RowScopeContext = createContext<RowScope | null>(null)

export function useRowState(source: string): { state: RowState | null; scope: RowScope | null } {
  const scope = useContext(RowScopeContext)
  if (!scope || !scope.turn) return { state: null, scope }
  return { state: scope.turn.rows.get(rowKey(scope.lineId, source)) ?? null, scope }
}

/** What the plan card on a line draws: the turn's plan when this line holds
 *  it, the note that it was superseded, or nothing (outside a turn). */
export interface PlanScope {
  plan: TurnPlan | null
  superseded: boolean
  turn: TurnView
  /** The turn's lines by id: a slot draws its row inside its own line's scope. */
  lines: ReadonlyMap<string, BlackboardLine>
  onCommit: (id: string, text: string) => void
}

export const PlanScopeContext = createContext<PlanScope | null>(null)

// ── Rows the engineer dismissed (this screen only; the record stays) ─────

let dismissed: ReadonlySet<string> = new Set()
const listeners = new Set<() => void>()

export function dismissRow(key: string): void {
  dismissed = new Set([...dismissed, key])
  for (const l of listeners) l()
}

export function useDismissed(key: string | null): boolean {
  const set = useSyncExternalStore(
    (cb) => {
      listeners.add(cb)
      return () => listeners.delete(cb)
    },
    () => dismissed,
  )
  return key !== null && set.has(key)
}
