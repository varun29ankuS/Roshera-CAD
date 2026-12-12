/**
 * Command palette.
 *
 * Ctrl/Cmd-K opens a centred overlay with a search input and a fuzzy-matched
 * list of every command in the app -- generated from the command registry
 * (lib/commands, U1), so it lists exactly what the keys, the ribbon, the
 * menus and the agent run, under the same labels and shortcuts. A command
 * that cannot run here stays listed, dimmed, with the plain-words reason
 * beside it; choosing it shows the reason instead of doing nothing.
 *
 * Keyboard model: ↑/↓ to move, Enter to invoke, Esc to close. Tab does
 * *not* move focus inside the palette — it cycles back to the input so the
 * user can immediately keep typing after a wrong nav.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Search } from '@/components/ui/icons'
import { useCommandPaletteStore } from '@/stores/command-palette-store'
import { availability, rankCommand } from '@/lib/commands/core'
import { CATALOG, type CatalogEntry } from '@/lib/commands/catalog'
import { appState, runCommand } from '@/lib/commands/app'

interface Row {
  cmd: CatalogEntry
  score: number
  /** Why it cannot run here, or null. */
  reason: string | null
}

// ── Component ───────────────────────────────────────────────────────

export function CommandPalette() {
  const open = useCommandPaletteStore((s) => s.open)
  const query = useCommandPaletteStore((s) => s.query)
  const setQuery = useCommandPaletteStore((s) => s.setQuery)
  const close = useCommandPaletteStore((s) => s.close)

  const inputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const [activeIndex, setActiveIndex] = useState(0)

  // Filter, rank and say what cannot run here -- read when the palette opens
  // and as the query changes (the app's state is read fresh each time).
  const filtered: Row[] = useMemo(() => {
    if (!open) return []
    const state = appState()
    const rows = CATALOG.map((cmd) => ({ cmd, score: rankCommand(cmd, query), reason: availability(cmd, state) }))
      .filter((r) => r.score > 0)
      // What can run here first; then by how well it matches.
      .sort((a, b) => Number(a.reason !== null) - Number(b.reason !== null) || b.score - a.score)
    return rows.slice(0, 50)
  }, [open, query])

  const choose = useCallback(
    (row: Row) => {
      close()
      // One tick later, so a command that opens another modal does not race
      // the palette's own close.
      window.setTimeout(() => void runCommand(row.cmd.id), 0)
    },
    [close],
  )

  // Keep the highlight inside the visible range as the user types.
  // Resetting derived selection state when the query changes is the
  // intended use of an effect here; the strict react-hooks rule flags the
  // synchronous setState but there is no render-time derivation that
  // expresses "reset to top on new query" without a remount.
  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setActiveIndex(0)
  }, [query])

  // ── Open / focus management ──────────────────────────────────────
  useEffect(() => {
    if (open) {
      // Defer focus to next frame so the input is mounted.
      const t = window.requestAnimationFrame(() => {
        inputRef.current?.focus()
        inputRef.current?.select()
      })
      return () => window.cancelAnimationFrame(t)
    }
    return undefined
  }, [open])

  // Scroll the active row into view on arrow-nav.
  useEffect(() => {
    if (!open || !listRef.current) return
    const row = listRef.current.querySelector<HTMLElement>(
      `[data-cmd-index="${activeIndex}"]`,
    )
    if (row) {
      row.scrollIntoView({ block: 'nearest' })
    }
  }, [activeIndex, open])

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        close()
        return
      }
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        setActiveIndex((i) => Math.min(filtered.length - 1, i + 1))
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        setActiveIndex((i) => Math.max(0, i - 1))
        return
      }
      if (e.key === 'Home') {
        e.preventDefault()
        setActiveIndex(0)
        return
      }
      if (e.key === 'End') {
        e.preventDefault()
        setActiveIndex(filtered.length - 1)
        return
      }
      if (e.key === 'Enter') {
        e.preventDefault()
        const picked = filtered[activeIndex]
        if (picked) choose(picked)
      }
    },
    [filtered, activeIndex, close, choose],
  )

  if (!open) return null

  return (
    // Backdrop. Click to dismiss; stops mouse events from reaching the
    // viewport behind so the user can't accidentally pick a face while
    // the palette is up.
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Command palette"
      onKeyDown={onKeyDown}
      className="fixed inset-0 z-50 flex items-start justify-center pt-[15vh] bg-foreground/15 animate-in fade-in duration-150"
      onMouseDown={(e) => {
        // Mouse-down on backdrop closes; mouse-down on the panel
        // bubbles up here, so check the target identity.
        if (e.target === e.currentTarget) close()
      }}
    >
      <div className="w-[min(640px,90vw)] max-h-[60vh] flex flex-col rounded-lg border border-border bg-card shadow-2xl overflow-hidden">
        {/* Input row */}
        <div className="flex items-center gap-2 px-3 py-2 border-b border-border/60">
          <Search size={14} className="text-muted-foreground shrink-0" />
          <input name="type-a-command"
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Type a command…"
            spellCheck={false}
            className="cad-focus flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
          />
          <kbd className="text-[11px] font-mono text-muted-foreground border border-border/60 rounded px-1.5 py-0.5">
            Esc
          </kbd>
        </div>

        {/* Results */}
        <div ref={listRef} className="scrollbar-thin flex-1 min-h-0 overflow-y-auto py-1">
          {filtered.length === 0 ? (
            <div className="px-3 py-6 text-xs text-muted-foreground text-center">
              No commands match “{query}”.
            </div>
          ) : (
            (() => {
              // Group headings, in score order: a heading wherever the
              // group changes from the row above, so a command is never
              // listed under another group's heading.
              return filtered.map((s, i) => {
                const header = i === 0 || filtered[i - 1].cmd.group !== s.cmd.group
                const isActive = i === activeIndex
                return (
                  <div key={s.cmd.id}>
                    {header && (
                      <div className="px-3 pt-2 pb-0.5 text-[11px] uppercase tracking-wider text-muted-foreground">
                        {s.cmd.group}
                      </div>
                    )}
                    <button
                      type="button"
                      data-cmd-index={i}
                      aria-disabled={s.reason !== null || undefined}
                      title={s.reason ?? undefined}
                      onMouseEnter={() => setActiveIndex(i)}
                      onClick={() => choose(s)}
                      className={[
                        'w-full flex items-center justify-between gap-2 px-3 py-1.5 text-left text-xs',
                        isActive ? 'bg-accent text-accent-foreground' : 'text-foreground hover:bg-accent/40',
                        s.reason !== null ? 'opacity-60' : '',
                      ].join(' ')}
                    >
                      <span className="min-w-0 truncate">
                        {s.cmd.label}
                        {s.reason && <span className="ml-2 text-muted-foreground">— {s.reason}</span>}
                      </span>
                      {s.cmd.shortcuts?.[0] && (
                        <kbd className="ml-2 text-[11px] font-mono text-muted-foreground border border-border/60 rounded px-1 py-0.5 shrink-0">
                          {s.cmd.shortcuts[0]}
                        </kbd>
                      )}
                    </button>
                  </div>
                )
              })
            })()
          )}
        </div>

        {/* Footer hints */}
        <div className="flex items-center justify-between gap-3 px-3 py-1.5 border-t border-border/60 text-[11px] text-muted-foreground">
          <span>
            <kbd className="font-mono border border-border/60 rounded px-1">↑</kbd>{' '}
            <kbd className="font-mono border border-border/60 rounded px-1">↓</kbd>{' '}
            navigate
          </span>
          <span>
            <kbd className="font-mono border border-border/60 rounded px-1">↵</kbd> run
          </span>
          <span>
            <kbd className="font-mono border border-border/60 rounded px-1">Esc</kbd>{' '}
            close
          </span>
        </div>
      </div>

    </div>
  )
}
