/**
 * Persistent document tab strip (see vault
 * `Research/2026-07-31-ui-pass-spec.md` §3c).
 *
 * Documents used to be reachable only through `File → New` / `File →
 * Open Document` — right plumbing, wrong shape: a submenu suits rare
 * actions, and switching documents is something an engineer does
 * constantly. This renders documents as tabs: click to switch (in
 * place — see `stores/document-store.ts`), double-click a label (or
 * right-click → Rename) to rename in place (`PATCH /api/documents/{id}`,
 * `lib/documents-api.ts::renameDocument`), `×` or right-click → Close
 * to close the VIEW, `+` for New or to reopen a hidden document.
 *
 * ★ Source of truth for WHICH DOCUMENTS EXIST is always `GET /api/documents`
 * (via `useDocumentStore`), never localStorage. A document created outside
 * this UI — by an agent over MCP, another browser, a fresh profile — must
 * still be reachable. localStorage here remembers only which documents this
 * browser has OPEN as tabs (`lib/open-tabs.ts`, a per-browser view
 * preference); the active document is always shown, since hiding the tab
 * you're standing in would make the document unreachable from the strip.
 * Every other document is under the `+` menu's "Open existing" section
 * (Varun 2026-11-18: a fresh browser opened onto "few 10's of tabs").
 *
 * Documents are durable: closing a tab only takes it out of the open set.
 * The document itself stays registered on the backend and reappears under
 * `+` — nothing here ever deletes anything, and the wording below must
 * never imply otherwise.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import {
  Plus,
  X,
} from '@/components/ui/icons'
import { ContextMenu, ContextMenuItem } from '@/components/ui/context-menu'
import { cn } from '@/lib/utils'
import { type DocumentInfo } from '@/lib/documents-api'
import { useDocumentStore } from '@/stores/document-store'
import { useBlackboardStore } from '@/stores/blackboard-store'
import {
  hiddenDocuments as hiddenDocumentsOf,
  readOpenIds,
  visibleTabs,
  withClosed,
  withOpened,
  writeOpenIds,
} from '@/lib/open-tabs'

/** This browser's storage, or one that remembers nothing when blocked. */
function tabStorage(): Pick<Storage, 'getItem' | 'setItem'> {
  try {
    return window.localStorage
  } catch {
    return { getItem: () => null, setItem: () => undefined }
  }
}

function reportFailure(action: string, error?: string) {
  console.error(`[DocumentTabs] ${action} failed:`, error)
  useBlackboardStore.getState().addLine(`${action} failed: ${error ?? 'backend unreachable'}`, 'system')
}

const SHORT_MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']

/** "Aug 8, 09:12" — the row's date discriminator. Rows sharing a name
 *  (four "Untitled" documents on this server today) are otherwise
 *  indistinguishable; this is the human-legible tiebreaker, with the id
 *  fragment below it as the last-resort one. */
function formatShortDate(epochMs: number): string {
  const d = new Date(epochMs)
  const hh = String(d.getHours()).padStart(2, '0')
  const mm = String(d.getMinutes()).padStart(2, '0')
  return `${SHORT_MONTHS[d.getMonth()]} ${d.getDate()}, ${hh}:${mm}`
}

/** First 8 chars of the document id, monospaced — the last-resort
 *  discriminator when two documents share both a name and a created-date
 *  display value. */
function idFragment(id: string): string {
  return id.slice(0, 8)
}

interface ContextMenuState {
  doc: DocumentInfo
  x: number
  y: number
}

/** Closed documents listed in the `+` menu before "Show all". */
const RECENT_DOCUMENTS_SHOWN = 6

/**
 * `inline`: the tabs sit in the middle of the top bar (the approved mockup)
 * instead of on a row of their own.
 */
export function DocumentTabs({ inline = false }: { inline?: boolean } = {}) {
  const documents = useDocumentStore((s) => s.documents)
  const switchingId = useDocumentStore((s) => s.switchingId)
  const wantedId = useDocumentStore((s) => s.wantedId)
  // The tab the user is on their way to: the last one clicked.
  const headingTo = wantedId ?? switchingId
  const refresh = useDocumentStore((s) => s.refresh)
  const switchTo = useDocumentStore((s) => s.switchTo)
  const createAndSwitch = useDocumentStore((s) => s.createAndSwitch)
  const renameDoc = useDocumentStore((s) => s.rename)

  // The documents opened in THIS browser (lib/open-tabs.ts): only these, and
  // the active one, are tabs (Varun 2026-11-18: "there are few 10's of tabs
  // open" -- every document ever made used to be a tab).
  const [openIds, setOpenIdsState] = useState<Set<string>>(() => readOpenIds(tabStorage()))
  const [addMenuOpen, setAddMenuOpen] = useState(false)
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null)
  const addMenuRef = useRef<HTMLDivElement | null>(null)

  // Rename in place: double-click a tab's label, or the context menu's
  // Rename item, opens an inline `<input>` over the label. `renamingId` is
  // the tab being edited; `renameValue` is its live draft text.
  const [renamingId, setRenamingId] = useState<string | null>(null)
  const [renameValue, setRenameValue] = useState('')
  const renameInputRef = useRef<HTMLInputElement | null>(null)

  const setOpenIds = useCallback((updater: (prev: Set<string>) => Set<string>) => {
    setOpenIdsState((prev) => {
      const next = updater(prev)
      if (next !== prev) writeOpenIds(tabStorage(), next)
      return next
    })
  }, [])

  // The document you are in -- switched to, created, or opened by an agent --
  // joins the strip and stays until you close its tab.
  useEffect(
    () =>
      useDocumentStore.subscribe((state) => {
        const activeId = state.documents.find((d) => d.active)?.id
        if (activeId) setOpenIds((prev) => withOpened(prev, activeId))
      }),
    [setOpenIds],
  )

  // The server says which document is open; ask it on load, and again
  // whenever someone else may have moved it: an agent's turn just ended (it
  // can open another document over MCP), or this window was away and is
  // looked at again. `refresh` follows the server when it has moved. The
  // server sends no frame when the open document changes, so these are the
  // moments the app can know to ask.
  useEffect(() => {
    void refresh()
    const ask = () => void refresh()
    const onVisible = () => {
      if (document.visibilityState === 'visible') ask()
    }
    window.addEventListener('roshera:agent-turn-ended', ask)
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      window.removeEventListener('roshera:agent-turn-ended', ask)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [refresh])

  useEffect(() => {
    if (!addMenuOpen) return
    const onPointer = (e: MouseEvent) => {
      if (addMenuRef.current && !addMenuRef.current.contains(e.target as Node)) {
        setAddMenuOpen(false)
      }
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setAddMenuOpen(false)
    }
    document.addEventListener('mousedown', onPointer)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onPointer)
      document.removeEventListener('keydown', onKey)
    }
  }, [addMenuOpen])

  // Visible tabs = the documents opened in this browser, and the active one
  // ALWAYS, so the document you're standing in can never vanish.
  const tabs = useMemo(() => visibleTabs(documents, openIds), [documents, openIds])
  // Keep the open document's tab in view: with many tabs it could sit
  // scrolled out of the strip, leaving no sign of which document is open.
  const tabStripRef = useRef<HTMLDivElement>(null)
  const activeTabId = tabs.find((d) => d.active)?.id
  useEffect(() => {
    tabStripRef.current
      ?.querySelector('[data-active]')
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [activeTabId, tabs.length])
  // Newest first: the document someone wants back is almost always a recent
  // one, and the list holds every document ever made.
  const hiddenDocuments = useMemo(() => hiddenDocumentsOf(documents, openIds), [documents, openIds])
  const [showAllDocs, setShowAllDocs] = useState(false)
  const shownDocuments = showAllDocs
    ? hiddenDocuments
    : hiddenDocuments.slice(0, RECENT_DOCUMENTS_SHOWN)

  /**
   * Names carried by more than one OPEN tab.
   *
   * The id fragment used to be printed on every tab, at the same width as the
   * date, which is where the strip lost its legibility: with 49 documents open
   * the overwhelming majority have a unique name and the hash tells the reader
   * nothing they can act on. It earns its place only where a name is genuinely
   * ambiguous — and it is, for `Untitled` (x4), `Depth probe v3
   * no-coincidence`, and four `Demo - ...` pairs, all of which are otherwise
   * indistinguishable on the strip.
   *
   * So the disambiguator appears exactly where it disambiguates. The full id
   * stays in the tab's `title`, reachable on hover, for every tab.
   */
  const ambiguousNames = useMemo(() => {
    const seen = new Map<string, number>()
    for (const d of tabs) seen.set(d.name, (seen.get(d.name) ?? 0) + 1)
    return new Set([...seen].filter(([, n]) => n > 1).map(([name]) => name))
  }, [tabs])

  const handleSwitch = useCallback(
    async (doc: DocumentInfo) => {
      // While one document loads the others can still be clicked: the last
      // click wins (stores/document-store.ts).
      if (headingTo ? headingTo === doc.id : doc.active) return
      const result = await switchTo(doc.id)
      if (!result.success) reportFailure(`Switching to ${doc.name}`, result.error)
    },
    [headingTo, switchTo],
  )

  /** Close `doc`'s tab. If it's the active one, switch to a neighbour
   *  FIRST (never optimistic — the tab only disappears once that switch
   *  is confirmed), then close. If there is no neighbour to fall back to,
   *  keep the tab — never leave zero tabs. */
  const closeTab = useCallback(
    async (doc: DocumentInfo) => {
      if (!doc.active) {
        setOpenIds((prev) => withClosed(prev, doc.id))
        return
      }
      const idx = tabs.findIndex((d) => d.id === doc.id)
      const neighbor = tabs[idx - 1] ?? tabs[idx + 1]
      if (!neighbor) return // only tab open — nothing to fall back to
      const result = await switchTo(neighbor.id)
      if (!result.success) {
        reportFailure(`Closing ${doc.name} (switching to ${neighbor.name})`, result.error)
        return
      }
      setOpenIds((prev) => withClosed(prev, doc.id))
    },
    [tabs, switchTo, setOpenIds],
  )

  const handleCloseClick = useCallback(
    (e: React.MouseEvent, doc: DocumentInfo) => {
      e.stopPropagation()
      void closeTab(doc)
    },
    [closeTab],
  )

  /** Close every tab except `keep`. If `keep` isn't active, switch to it
   *  first (confirmed) so the surviving tab is never one you've left. */
  const closeOthers = useCallback(
    async (keep: DocumentInfo) => {
      if (!keep.active) {
        const result = await switchTo(keep.id)
        if (!result.success) {
          reportFailure(`Switching to ${keep.name}`, result.error)
          return
        }
      }
      setOpenIds(() => new Set([keep.id]))
    },
    [switchTo, setOpenIds],
  )

  const handleNew = useCallback(async () => {
    setAddMenuOpen(false)
    const result = await createAndSwitch()
    if (!result.success) reportFailure('Creating a new document', result.error)
  }, [createAndSwitch])

  const handleOpenExisting = useCallback(
    async (doc: DocumentInfo) => {
      setAddMenuOpen(false)
      setOpenIds((prev) => withOpened(prev, doc.id))
      if (!doc.active) {
        const result = await switchTo(doc.id)
        if (!result.success) reportFailure(`Opening ${doc.name}`, result.error)
      }
    },
    [switchTo, setOpenIds],
  )

  const handleContextMenu = useCallback((e: React.MouseEvent, doc: DocumentInfo) => {
    e.preventDefault()
    setContextMenu({ doc, x: e.clientX, y: e.clientY })
  }, [])

  /** Open the inline rename input for `doc`, seeded with its current name.
   *  Never while a switch is in flight — committing a rename against a
   *  document mid-switch is a race neither side needs to handle. */
  const startRename = useCallback(
    (doc: DocumentInfo) => {
      if (switchingId) return
      setRenameValue(doc.name)
      setRenamingId(doc.id)
    },
    [switchingId],
  )

  const cancelRename = useCallback(() => setRenamingId(null), [])

  /** Commit the draft name. No-ops (silently) on an empty/unchanged draft —
   *  those aren't failures, just nothing to do. */
  const commitRename = useCallback(async () => {
    const id = renamingId
    setRenamingId(null)
    if (!id) return
    const doc = documents.find((d) => d.id === id)
    if (!doc) return
    const trimmed = renameValue.trim()
    if (!trimmed || trimmed === doc.name) return
    const result = await renameDoc(id, trimmed)
    if (!result.success) reportFailure(`Renaming ${doc.name}`, result.error)
  }, [renamingId, renameValue, documents, renameDoc])

  // Focus + select the input's text the moment a rename opens.
  useLayoutEffect(() => {
    if (!renamingId) return
    renameInputRef.current?.focus()
    renameInputRef.current?.select()
  }, [renamingId])

  // Nothing to show before the first successful fetch — a bare `+` with
  // no context reads as broken chrome rather than "loading".
  if (documents.length === 0) return null

  return (
    <div
      className={cn(
        'flex shrink-0 items-center gap-0.5',
        inline ? 'h-8 min-w-0 max-w-full' : 'h-11 border-b border-border bg-card/60 px-1.5',
      )}
    >
      {/* Scrollable region for the tabs ONLY. `overflow-x-auto` on this
          element implicitly computes `overflow-y: auto` too (a CSS
          coupling gotcha — you cannot set only one axis to non-visible),
          which CLIPS any `position: absolute` popover anchored inside it
          the instant it extends below this row's height — the `+`
          menu was silently invisible for exactly this reason (confirmed
          live: correct DOM, z-index, computed styles, but
          `elementFromPoint` hit the panel behind it). The `+` button and
          its dropdown below live OUTSIDE this scroller so they're never
          clipped. */}
      <div
        ref={tabStripRef}
        // No scrollbar: a native bar with arrow buttons inside a 36px top bar
        // is taller than the tabs it scrolls. The wheel moves the strip
        // sideways, and the open document's tab is always brought into view.
        onWheel={(e) => {
          if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) e.currentTarget.scrollLeft += e.deltaY
        }}
        className="flex items-center gap-1 h-full overflow-x-auto min-w-0 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        role="tablist"
        aria-label="Open documents"
      >
      {tabs.map((doc) => {
        const isSwitchingHere = headingTo === doc.id
        // A click shows at once: while a switch runs, the tab being opened
        // looks selected (its underline pulses until the document is on
        // screen) and the tab being left steps back. Varun 2026-12-12: "why
        // tabs dont change instantly" -- the old tab kept the selected look
        // for the whole server round trip, so the click read as ignored.
        const looksSelected = headingTo ? isSwitchingHere : doc.active
        const onlyTab = tabs.length === 1
        return (
          <div
            key={doc.id}
            role="tab"
            aria-selected={looksSelected}
            tabIndex={0}
            onKeyDown={(e) => {
              if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                e.preventDefault()
                void handleSwitch(doc)
              }
            }}
            aria-busy={isSwitchingHere || undefined}
            data-active={doc.active || undefined}
            data-switching={isSwitchingHere || undefined}
            onClick={() => void handleSwitch(doc)}
            onContextMenu={(e) => handleContextMenu(e, doc)}
            title={`${doc.name} — created ${formatShortDate(doc.createdAt)} · ${doc.id} — its own Blackboard notes, timeline, and model. Switching loads that document's notebook, not this one's.`}
            className={cn(
              // The active tab is read at a glance, the established CAD way:
              // it takes the viewport's own ground (it is the document the
              // canvas below is showing), stands in a drawn frame
              // (`--border-strong`, kept for the few things that genuinely
              // want a drawn edge), carries the selection underline TabChip
              // uses (status-pill.tsx) and the strongest text on the strip.
              // Inactive tabs recede to muted text on the bar, no fill, no
              // frame. The old treatment
              // (a 10% wash of a near-black primary over a near-white bar, a
              // solid dot) read as a hover state, and the dot reads as
              // "unsaved" in every editor an engineer has used.
              'cad-focus group relative flex h-7 items-center gap-1.5 pl-2.5 pr-1 rounded-t border text-[12px] shrink-0 max-w-[180px] cursor-pointer transition-colors',
              'after:pointer-events-none after:absolute after:inset-x-0 after:bottom-0 after:h-0.5 after:content-[""]',
              looksSelected
                ? cn('bg-background border-border-strong/70 text-foreground font-semibold shadow-sm', isSwitchingHere ? 'after:bg-primary/70 after:animate-pulse' : 'after:bg-primary')
                : 'border-transparent text-muted-foreground hover:text-foreground hover:bg-accent/40 after:bg-transparent',
              headingTo && !isSwitchingHere && 'opacity-70',
            )}
          >
            {isSwitchingHere && (
              <span
                aria-hidden
                className="inline-block w-2 h-2 rounded-full bg-primary shrink-0 animate-pulse"
              />
            )}
            <span className="min-w-0 flex items-baseline leading-tight">
              {renamingId === doc.id ? (
                <input name="document-tabs-field-2"
                  ref={renameInputRef}
                  value={renameValue}
                  onChange={(e) => setRenameValue(e.target.value)}
                  onClick={(e) => e.stopPropagation()}
                  onDoubleClick={(e) => e.stopPropagation()}
                  onBlur={() => void commitRename()}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault()
                      void commitRename()
                    } else if (e.key === 'Escape') {
                      e.preventDefault()
                      cancelRename()
                    }
                  }}
                  aria-label={`Rename ${doc.name}`}
                  className="w-full min-w-0 bg-transparent border-b border-primary/60 outline-none truncate"
                />
              ) : (
                <span
                  className="flex min-w-0 items-baseline gap-1"
                  onDoubleClick={(e) => {
                    e.stopPropagation()
                    startRename(doc)
                  }}
                  title="Double-click to rename"
                >
                  <span className="truncate">{doc.name}</span>
                  {/* The date line is gone: with the strip on one line the tab is
                      a name, and `title` already carries name + date + full id on
                      hover. The id fragment stays INLINE for ambiguous names only
                      — two tabs reading the same word, with the discriminator
                      hidden behind a hover, is worse than a little noise. */}
                  {/* Two tabs reading the same word are told apart by WHEN
                      they were made -- a person recognises a time, not a hex
                      id (the full id stays in the tooltip). */}
                  {ambiguousNames.has(doc.name) && (
                    <span className="shrink-0 text-[11px] text-muted-foreground/70">
                      · {formatShortDate(doc.createdAt)}
                    </span>
                  )}
                </span>
              )}
            </span>
            <button
              type="button"
              onClick={(e) => handleCloseClick(e, doc)}
              title={
                onlyTab && doc.active
                  ? 'Nothing to switch to — open another document first'
                  : doc.active
                    ? 'Close — switches to a neighbouring tab first. The document stays open — reopen it from the + menu'
                    : "Close this tab. The document stays open — reopen it from the + menu"
              }
              aria-label={`Close ${doc.name} tab`}
              disabled={onlyTab && doc.active}
              className={cn(
                'shrink-0 rounded p-0.5 transition-opacity',
                onlyTab && doc.active
                  ? 'opacity-0 pointer-events-none'
                  : 'opacity-0 group-hover:opacity-100 text-muted-foreground/60 hover:text-foreground hover:bg-accent/50',
              )}
            >
              <X size={11} />
            </button>
          </div>
        )
      })}
      </div>

      <div ref={addMenuRef} className="relative shrink-0">
        <button
          type="button"
          onClick={() => setAddMenuOpen((v) => !v)}
          title="New document, or reopen one that's closed"
          aria-label="New or open document"
          aria-expanded={addMenuOpen}
          className="flex items-center justify-center h-6 w-6 rounded text-muted-foreground hover:text-foreground hover:bg-accent/30 transition-colors"
        >
          <Plus size={14} />
        </button>
        {addMenuOpen && (
          <div className="absolute left-0 top-full mt-1 z-[100] min-w-[200px] rounded-md border border-border bg-card shadow-lg py-1 text-[12px]">
            <button
              type="button"
              onClick={() => void handleNew()}
              className="w-full text-left px-3 py-1.5 hover:bg-accent/40 text-foreground/90"
            >
              + New document
            </button>
            {hiddenDocuments.length > 0 && (
              <>
                <div className="my-1 border-t border-border/40" />
                <div className="px-3 py-1 text-[11px] uppercase tracking-wide text-muted-foreground/60">
                  Open existing
                </div>
                <div className="max-h-[50vh] overflow-y-auto">
                {shownDocuments.map((doc) => (
                  <button
                    key={doc.id}
                    type="button"
                    onClick={() => void handleOpenExisting(doc)}
                    title={`${doc.name} — created ${formatShortDate(doc.createdAt)} · ${doc.id}`}
                    className="w-full flex flex-col min-w-0 text-left px-3 py-1.5 hover:bg-accent/40"
                  >
                    <span className="truncate text-foreground/90">{doc.name}</span>
                    <span className="truncate text-[11px] text-muted-foreground/60 tabular-nums">
                      {formatShortDate(doc.createdAt)}
                      <span className="font-mono"> · {idFragment(doc.id)}</span>
                    </span>
                  </button>
                ))}
                </div>
                {hiddenDocuments.length > RECENT_DOCUMENTS_SHOWN && (
                  <button
                    type="button"
                    onClick={() => setShowAllDocs((v) => !v)}
                    className="w-full text-left px-3 py-1.5 text-[11px] text-muted-foreground hover:bg-accent/40"
                  >
                    {showAllDocs
                      ? 'Show recent only'
                      : `Show all (${hiddenDocuments.length})`}
                  </button>
                )}
              </>
            )}
          </div>
        )}
      </div>

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          onClose={() => setContextMenu(null)}
          aria-label="Document tab actions"
        >
          <ContextMenuItem
            onClick={() => {
              startRename(contextMenu.doc)
              setContextMenu(null)
            }}
          >
            Rename
          </ContextMenuItem>
          <ContextMenuItem
            disabled={tabs.length === 1 && contextMenu.doc.active}
            title={
              tabs.length === 1 && contextMenu.doc.active
                ? 'Nothing to switch to — open another document first'
                : 'Close this tab. The document stays open — reopen it from the + menu'
            }
            onClick={() => {
              void closeTab(contextMenu.doc)
              setContextMenu(null)
            }}
          >
            Close
          </ContextMenuItem>
          <ContextMenuItem
            disabled={tabs.length === 1}
            title={tabs.length === 1 ? 'No other tabs to close' : undefined}
            onClick={() => {
              void closeOthers(contextMenu.doc)
              setContextMenu(null)
            }}
          >
            Close others
          </ContextMenuItem>
        </ContextMenu>
      )}
    </div>
  )
}
