import { useEffect } from 'react'
import { create, type StoreApi, type UseBoundStore } from 'zustand'
import {
  createApprovalsClient,
  initialApprovals,
  reduceApprovals,
  type ApprovalEvent,
  type ApprovalsApi,
  type ApprovalsBoard,
  type ApprovalsClient,
  type Decision,
} from '@/lib/approvals'
import { browserPollClock, createSharedPoll } from '@/lib/shared-poll'

/**
 * The approval requests the agent is waiting on (lib/approvals.ts holds the
 * rules; this is where they live in the app).
 *
 * # Why a poll
 *
 * The approval contract is REST only -- no WebSocket frame announces a new
 * request -- and the app's WS surface is geometry-shaped (the reason the
 * Blackboard's own notebook polls, `blackboard-api.ts`). So the pending list
 * is asked for every {@link APPROVALS_POLL_MS} while the agent panel is open
 * and the tab is visible, with one request in flight at a time; coming back
 * to the tab asks at once. Nothing polls while the panel is collapsed.
 *
 * The poll is shared (`lib/shared-poll.ts`): the Blackboard mounts in more
 * than one place, and two mounts must never mean two polls.
 */
export const APPROVALS_POLL_MS = 3000

export interface ApprovalsStore {
  useStore: UseBoundStore<StoreApi<{ board: ApprovalsBoard }>>
  dispatch: (event: ApprovalEvent) => void
  client: ApprovalsClient
  decide: (id: string, decision: Decision, note: string) => void
  dismiss: (id: string) => void
  seen: (id: string) => void
}

/** A board, its reducer and a client over `api`. The app has one (below);
 *  the fixtures page makes its own over a transport with no server behind it. */
export function createApprovalsStore(api: ApprovalsApi): ApprovalsStore {
  const useStore = create<{ board: ApprovalsBoard }>(() => ({ board: initialApprovals }))
  const dispatch = (event: ApprovalEvent) => useStore.setState((s) => ({ board: reduceApprovals(s.board, event) }))
  const client = createApprovalsClient({ ...api, dispatch, getState: () => useStore.getState().board })
  return {
    useStore,
    dispatch,
    client,
    decide: (id, decision, note) => void client.decide(id, decision, note),
    dismiss: (id) => dispatch({ type: 'dismiss', id }),
    seen: (id) => dispatch({ type: 'seen', id }),
  }
}

/** The app's approvals: plain `fetch`, which carries the session's bearer
 *  token through the global interceptor (`auth.ts` `installFetchAuth`) and no
 *  `X-Roshera-Agent` header -- the app answers as a person. */
export const approvals = createApprovalsStore({
  transport: (url, init) => fetch(url, init),
  base: import.meta.env.VITE_API_URL || '',
})

export const useApprovals = approvals.useStore

/** One poll however many boards are open; none while the tab is hidden, one
 *  at once on return, none when no board is open. The answer lands in the
 *  store through the client, so the subscribers themselves read nothing. */
const approvalsPoll = createSharedPoll<void>({
  load: () => approvals.client.poll(),
  intervalMs: APPROVALS_POLL_MS,
  ...browserPollClock(),
})

const readsThroughStore = () => {}

/** Poll for approval requests while `active` (the agent panel is open). */
export function useApprovalPolling(active: boolean): void {
  useEffect(() => (active ? approvalsPoll.subscribe(readsThroughStore) : undefined), [active])
}
