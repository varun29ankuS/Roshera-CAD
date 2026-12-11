import { create } from 'zustand'

/** `main`'s id on the wire: the nil uuid (the server also accepts "main"). */
export const MAIN_BRANCH_ID = '00000000-0000-0000-0000-000000000000'

/**
 * The branch the live model holds and new steps are recorded on: ONE value
 * for the whole app. The history strip, the part tree, the status bar, the
 * blackboard and the feature panels all read it. Before (2026-12-11) it was
 * local state in the history strip while the others read `main`, so after a
 * switch the strip showed the branch and the tree still showed main.
 *
 * The server is the authority: the store is seeded from
 * `GET /api/branches/active` (a reload, a second client, an agent's
 * switch) and set from a switch the server confirmed.
 */
interface BranchState {
  activeBranchId: string
  /** Record a switch the server confirmed. */
  setActiveBranchId: (id: string) => void
  /** Read the recording branch from the server; keeps the last value when
   *  the server cannot be reached. */
  syncFromServer: () => Promise<void>
}

export const useBranchStore = create<BranchState>((set) => ({
  activeBranchId: MAIN_BRANCH_ID,
  setActiveBranchId: (id) => set({ activeBranchId: id }),
  syncFromServer: async () => {
    try {
      const resp = await fetch('/api/branches/active')
      if (!resp.ok) return
      const body: unknown = await resp.json()
      const id = recordingBranchFrom(body)
      if (id) set({ activeBranchId: id })
    } catch {
      // Backend not reachable: keep the last known branch.
    }
  },
}))

/** The branch id in a `GET /api/branches/active` answer, or `null`. */
export function recordingBranchFrom(body: unknown): string | null {
  if (!body || typeof body !== 'object') return null
  const id = (body as { branch_id?: unknown }).branch_id
  return typeof id === 'string' && id.length > 0 ? id : null
}
