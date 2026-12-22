/**
 * Document registry + in-place switch — the single place that knows how to
 * move the live app from one document to another WITHOUT a page reload.
 *
 * Switching used to be `openDocument()` followed by `window.location.reload()`.
 * That worked (every store re-hydrates from scratch) but reads as tearing the
 * whole app down for what should feel like clicking a tab — Varun, live:
 * "the switching is not easy." The backend's `POST /api/documents/{id}/open`
 * (`documents.rs::activate`) already resets model/timeline/notebooks
 * server-side and replays through the cold-boot path; nothing broadcasts that
 * over the WebSocket (verified against `documents.rs` — no broadcast call in
 * `activate`), so the client's job is to re-fetch the same things a reload
 * would have re-fetched, not to restart.
 *
 * What this does NOT need to do, and why:
 *  - Re-handshake the WebSocket. `AppState.active_document` is a single
 *    process-wide value, not session- or connection-scoped (verified in
 *    `main.rs`) — the existing WS connection already serves whichever
 *    document is active the moment the backend flips it.
 *  - Touch the auth token. Auth is purely user-scoped (`auth_middleware.rs`);
 *    switching documents neither requires nor invalidates it.
 *
 * What it DOES re-fetch after the backend confirms the switch:
 *  - The scene (`refreshSceneFromServer`, `lib/ws-bridge.ts`) — same primitive
 *    the WS reconnect path uses for a full scene resync.
 *  - The Blackboard's one document notebook (`enterNotebook`,
 *    `lib/blackboard-api.ts`) — the backend resolves it against its own
 *    global `active_document`, so this is a plain re-fetch, nothing to swap.
 *  - The document list itself, so every tab's `active` flag is current.
 *
 * What it DOES reset: the ACP agent session (`resetAcpClient`,
 * `lib/acp-blackboard.ts`). A session's conversational history belongs to
 * the document it was opened against — carrying it across a switch would
 * have the agent answer the next turn about a document it can no longer
 * see. Unlike the WS connection above, this is genuinely session-scoped, so
 * it genuinely needs the reset; the next `getAcpClient()` call opens a
 * fresh session lazily, same as after any other client-discarded reset.
 *
 * `epoch` is the invalidation signal for everything else that hydrates from
 * server state on its own schedule but has no reason to import this store's
 * internals — Timeline resets its selected branch to `main` (the backend
 * resets it there too) and re-fetches history; ModelTree re-fetches hierarchy
 * + datums; the unit selector re-fetches the document's display unit. Same
 * idiom as `units-store.ts`'s `unitEpoch` — a monotonic counter a subscriber
 * adds to its own fetch-on-mount `useEffect` dependency array.
 *
 * `epoch` is NOT set by any action here. It counts the document changes
 * `lib/document-scope.ts` announces (the subscription at the foot of this
 * file), and every path that changes the open document goes through
 * `enterDocument` there: `switchTo` (a tab, a new document) and `refresh`
 * (the list re-read finds the server in another document: an agent moved it
 * over MCP). `File > New` reloads the page instead. It used to be bumped by
 * hand in `switchTo` alone, so after an agent's switch the caches emptied
 * but no panel keyed by `epoch` reloaded: the Drawing workspace kept the
 * previous document's sheets (2026-11-26).
 *
 * ★ Never optimistic: `active` on every `DocumentInfo` in `documents`, and
 * `epoch`, only change AFTER the backend confirms — never on click. A tab
 * that highlights before the switch actually lands is the exact
 * data-loss-shaped mistake this was built to avoid.
 */
import { create } from 'zustand'
import { createDocument, listDocuments, openDocument, renameDocument, type DocumentInfo } from '@/lib/documents-api'
import { leaveScene, refreshSceneFromServer } from '@/lib/ws-bridge'
import { enterNotebook, flushNotebook } from '@/lib/blackboard-api'
import { establishAcpSession, getAcpSessionId, resetAcpClient } from '@/lib/acp-blackboard'
import { currentDocument, enterDocument, isCurrentScope, onDocumentChange, scopeToken } from '@/lib/document-scope'
import { keepDocumentView } from '@/lib/document-views'

export interface DocumentSwitchResult {
  success: boolean
  error?: string
}

interface DocumentStoreState {
  documents: DocumentInfo[]
  /** Id of the document currently being switched to, else `null`. Drives the
   *  busy indicator on its tab — a switch with zero visible feedback reads
   *  as a dead click, not a fast one. */
  switchingId: string | null
  /** The tab clicked last while another was still loading: it opens next.
   *  The strip shows it as chosen at once. `null` when nothing waits. */
  wantedId: string | null
  /** How many times the open document has changed under the app. Moved only
   *  by `lib/document-scope.ts` (see the foot of this file), never set here. */
  epoch: number
  /** Re-fetch the document list. Switches nothing on the server; when the
   *  server turns out to be in another document than the app shows (an agent
   *  moved it), the app follows: scene, notebook and every `epoch` panel. */
  refresh: () => Promise<void>
  /** Create a document and switch to it in place. */
  createAndSwitch: (name?: string) => Promise<DocumentSwitchResult>
  /** Switch to an already-registered document in place. No-ops (success)
   *  if `id` is already active. While another switch runs the click waits
   *  its turn, and only the LAST one waits: a document clicked past on the
   *  way is not opened, and is not a failure. */
  switchTo: (id: string) => Promise<DocumentSwitchResult>
  /** Rename a document's catalog entry. Display name only — never touches
   *  geometry/timeline, and never requires `id` to be the active document.
   *  Updates `documents` locally from the backend's confirmed response, no
   *  refetch/reload needed. */
  rename: (id: string, name: string) => Promise<DocumentSwitchResult>
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : 'backend unreachable'
}

/** What the app holds of a document beyond the panels that load themselves
 *  on `epoch`: the scene and the Blackboard's notebook. Loaded on every
 *  change of document, whoever made it. */
function loadDocumentContents(): Promise<unknown> {
  // The part on screen belongs to the document just left. Under the new
  // tab's name it is a wrong picture, so it goes before the new one loads.
  leaveScene()
  // `enterNotebook`, not the poll's sync: writes still queued belong to the
  // document that was open and must not be sent into this one.
  return Promise.all([refreshSceneFromServer(), enterNotebook()])
}

/** The click waiting for the running switch to end. A newer click passes it
 *  over. */
let waiting: ((turn: 'go' | 'passed over') => void) | null = null

function waitForTurn(): Promise<'go' | 'passed over'> {
  waiting?.('passed over')
  return new Promise((resolve) => {
    waiting = resolve
  })
}

function nextTurn(): void {
  const next = waiting
  waiting = null
  next?.('go')
}

/** The document being created: pressing + again joins it instead of making
 *  another. */
let creating: Promise<DocumentSwitchResult> | null = null

export const useDocumentStore = create<DocumentStoreState>((set, get) => ({
  documents: [],
  switchingId: null,
  wantedId: null,
  epoch: 0,

  refresh: async () => {
    try {
      // An answer asked for before a switch still names the document that was
      // open then. Taking it moved the app back to the tab just left, on a
      // server already in the new one. The switch re-reads the list itself.
      const asked = scopeToken()
      const docs = await listDocuments()
      if (get().switchingId || !isCurrentScope(asked)) return
      const showing = currentDocument()
      set({ documents: docs })
      // A load continues in the document the server has open -- the one you
      // were in, kept across restarts -- as CAD tools do (Varun 2026-11-23:
      // "this should behave like how industry standards work"). It replaced
      // "a load starts in a fresh blank" (2026-11-18), which moved the shared
      // live model -- and every connected agent -- to a new blank on each
      // page load. A new document is made only when asked for.
      const active = docs.find((d) => d.active)
      // The app belongs to whatever the server has open -- also when
      // something other than this tab strip (an agent over MCP) moved it.
      // `enterDocument` says whether that is news: `switched` means the
      // server is in another document than the one on screen, so load it as
      // a tab switch does. (The agent's own session is left alone: it is the
      // one that moved.) A switch of this app's own, still landing, is not
      // second-guessed.
      if (active && active.id !== showing) keepDocumentView(showing)
      if (active && !get().switchingId && enterDocument(active.id) === 'switched') {
        await loadDocumentContents()
      }
    } catch {
      // Backend not reachable yet — leave the previous list (possibly
      // empty) in place; the caller decides whether to retry.
    }
  },

  switchTo: async (id: string) => {
    // `while`: another click may have taken the turn before this one resumed.
    while (get().switchingId) {
      set({ wantedId: id })
      if ((await waitForTurn()) === 'passed over') return { success: true }
    }
    set({ wantedId: null })
    const already = get().documents.find((d) => d.id === id)
    if (already?.active) return { success: true }

    set({ switchingId: id })
    try {
      keepDocumentView(currentDocument())
      // Notebook writes still queued were made in the document being left:
      // send them while it is still the server's active one.
      await flushNotebook()
      await openDocument(id)
      // Backend confirmed (200) — the new document is live server-side.
      // The agent's ACP session is scoped to the document it was talking
      // about (its cwd, its conversational history) — carrying it across a
      // switch would answer the next turn about the WRONG document. Reset
      // it here, never optimistically before the backend confirms, so the
      // next `getAcpClient()` call opens a fresh session against whatever
      // document is active by the time that call happens.
      const hadAgentSession = getAcpSessionId() !== null
      resetAcpClient()
      // The backend has CONFIRMED: from here on this is the active document,
      // so say so at once -- the tab, the history caches (`document-scope`)
      // and `epoch`. Every panel that hydrates on `epoch` (history, chapters,
      // checkpoints, datums, units, drawings, restore status) then loads IN
      // PARALLEL with the scene below, instead of waiting behind the
      // snapshot -- the largest payload of the switch, megabytes of mesh on
      // an imported document. Still never optimistic: nothing here moves
      // before `openDocument` returned 200. The tab first, then the scope:
      // `enterDocument` moves `epoch` (the foot of this file), and a panel
      // reloading on it must already find this document marked active.
      set((state) => ({
        documents: state.documents.map((d) => ({ ...d, active: d.id === id })),
      }))
      enterDocument(id, { reopened: true })
      // Re-hydrate the stores that own server-sourced state. A failure in
      // any one of these is reported by that primitive itself (scene sync
      // already posts a Blackboard line on failure); we still complete the
      // switch rather than leaving the UI half-migrated, since the backend
      // has already committed to the new document regardless.
      // `switchingId` stays set until the model is on screen: the tab shows
      // it is still loading, and a second switch cannot start mid-load.
      try {
        // A failed re-list keeps the locally confirmed list above: the switch
        // itself has landed and is not reported as failed.
        const [docs] = await Promise.all([listDocuments().catch(() => null), loadDocumentContents()])
        if (docs) set({ documents: docs })
      } finally {
        set({ switchingId: null })
        nextTurn()
      }
      // Open the fresh session NOW if the agent was connected before the
      // switch, rather than lazily on the next message: in between, the
      // header read "no session" and the AI chip went red as if the provider
      // had dropped, and the first prompt paid the whole startup on its own
      // clock. Never started when no session existed — a switch must not
      // spawn an agent the user had not connected. A failure here is the
      // same one the next prompt would meet, and it reports itself there.
      if (hadAgentSession) void establishAcpSession().catch(() => undefined)
      return { success: true }
    } catch (err) {
      set({ switchingId: null })
      nextTurn()
      return { success: false, error: errorMessage(err) }
    }
  },

  createAndSwitch: async (name?: string) => {
    if (creating) return creating
    creating = (async () => {
      try {
        const doc = await createDocument(name)
        set((s) => ({ documents: s.documents.some((d) => d.id === doc.id) ? s.documents : [...s.documents, doc] }))
        return await get().switchTo(doc.id)
      } catch (err) {
        return { success: false, error: errorMessage(err) }
      } finally {
        creating = null
      }
    })()
    return creating
  },

  rename: async (id: string, name: string) => {
    try {
      const updated = await renameDocument(id, name)
      set((state) => ({
        documents: state.documents.map((d) => (d.id === id ? updated : d)),
      }))
      return { success: true }
    } catch (err) {
      return { success: false, error: errorMessage(err) }
    }
  },
}))

// The open document changed -- by a tab here, or under the app (an agent).
// This is the only writer of `epoch`: one count of one fact, kept where the
// fact is announced, so no path can change the document and forget it.
// Learning which document the server has open when the list first loads is
// not a change: nothing on screen was about another document. Module
// lifetime, like the scoped caches' own subscriptions.
onDocumentChange((_documentId, entry) => {
  if (entry === 'switched') useDocumentStore.setState((state) => ({ epoch: state.epoch + 1 }))
})
