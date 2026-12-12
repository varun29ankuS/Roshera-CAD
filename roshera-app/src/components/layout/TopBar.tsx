import { useEffect } from 'react'
import {
  Menubar,
  MenubarContent,
  MenubarMenu,
  MenubarSeparator,
  MenubarTrigger,
  MenubarSub,
  MenubarSubContent,
  MenubarSubTrigger,
} from '@/components/ui/menubar'
import { useSceneStore } from '@/stores/scene-store'
import { useWSStore } from '@/stores/ws-store'
import { useThemeStore } from '@/stores/theme-store'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { WORKSPACES } from '@/lib/workspaces'
import { DocumentTabs } from '@/components/layout/DocumentTabs'
import { cn } from '@/lib/utils'
import { useCommandPaletteStore } from '@/stores/command-palette-store'
import { useUnitsStore } from '@/stores/units-store'
import { Badge } from '@/components/ui/badge'
import {
  Sun,
  Moon,
} from '@/components/ui/icons'
import { getDocumentUnit } from '@/lib/units-api'
import { useDocumentStore } from '@/stores/document-store'
import { UnitSelector } from '@/components/layout/UnitSelector'
import { CommandMenuItem } from '@/components/commands/CommandMenuItem'
import { EXPORTS, PICKS, VIEWS } from '@/lib/commands/catalog'

// Two-step export (POST /api/export → GET /api/download/:filename) is
// implemented in `lib/export-api.ts` and shared with the ToolBar Export
// flyout. Both surfaces hit the kernel directly so a missing AI key
// can't 5xx a deterministic export. Both success and failure post a
// Blackboard line so the user always gets visible feedback — a
// silent `console.error` was misread as "click does nothing" because
// the user had no reason to crack open DevTools.
export function TopBar() {
  const selectionMode = useSceneStore((s) => s.selectionMode)
  const status = useWSStore((s) => s.status)
  const docMode = useDocModeStore((s) => s.mode) ?? 'part'
  const setDocMode = useDocModeStore((s) => s.setMode)
  const openCommandPalette = useCommandPaletteStore((s) => s.openWith)
  const setDocumentUnitState = useUnitsStore((s) => s.setDocumentUnitState)
  // Bumps after an in-place document switch is confirmed
  // (`stores/document-store.ts`) — a different document can have a
  // different display unit, and without this the selector would keep
  // showing the PREVIOUS document's unit until something else touched it.
  const documentEpoch = useDocumentStore((s) => s.epoch)

  // On mount, and again on every confirmed document switch: GET the
  // backend's current document unit and seed the store. Best-effort: a
  // failure (backend not yet reachable) silently leaves the previous
  // value in place — no error surface, no spinner, no retry loop. The
  // selector PATCH path is authoritative; this is purely a sync so the
  // selector shows the right value for whichever document is live.
  useEffect(() => {
    // Guard against the cold-start race: if the user PATCHes a unit while
    // this GET is in flight, the epoch advances and the stale response must
    // NOT clobber the newer choice.
    const epochAtMount = useUnitsStore.getState().unitEpoch
    getDocumentUnit()
      .then((unit) => {
        if (useUnitsStore.getState().unitEpoch === epochAtMount) {
          setDocumentUnitState(unit)
        }
      })
      .catch(() => {
        // Best-effort: leave the previous value untouched.
      })
  // Deliberately NOT depending on `setDocumentUnitState` (stable zustand
  // setter) — only mount and `documentEpoch` should retrigger this.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [documentEpoch])

  return (
    <div className="flex items-center h-9 cad-panel border-b px-1">
      <div className="flex items-center gap-1.5 px-2">
        <img src="/logo.png" alt="" width={16} height={16} className="h-4 w-4" />
        <span className="text-xs font-semibold tracking-tight text-foreground">
          Roshera CAD
        </span>
      </div>

      {/* Every item is a registry command (lib/commands, U1): the same
          label, shortcut and reason the palette, the keys and the agent use. */}
      <Menubar className="border-none bg-transparent h-7 px-0">
        <MenubarMenu>
          <MenubarTrigger className="text-xs px-2 py-0.5 h-6">
            File
          </MenubarTrigger>
          <MenubarContent>
            {/* No shortcut on New: Ctrl+N is the browser's "new window" and
                never reaches the page. */}
            <CommandMenuItem id="file.new" />
            <MenubarSeparator />
            <CommandMenuItem id="file.import-step" />
            <MenubarSub>
              <MenubarSubTrigger>Export</MenubarSubTrigger>
              <MenubarSubContent>
                {EXPORTS.map((fmt) => (
                  <CommandMenuItem key={fmt} id={`file.export.${fmt.toLowerCase() as Lowercase<typeof fmt>}`} label={fmt} />
                ))}
              </MenubarSubContent>
            </MenubarSub>
            <MenubarSeparator />
            <CommandMenuItem id="file.delete-all-parts" destructive />
            <MenubarSeparator />
            <CommandMenuItem id="file.demos" />
          </MenubarContent>
        </MenubarMenu>

        <MenubarMenu>
          <MenubarTrigger className="text-xs px-2 py-0.5 h-6">
            Edit
          </MenubarTrigger>
          <MenubarContent>
            <CommandMenuItem id="edit.undo" />
            <CommandMenuItem id="edit.redo" />
            <MenubarSeparator />
            <CommandMenuItem id="edit.delete" />
            <CommandMenuItem id="edit.select-all" />
            <CommandMenuItem id="edit.deselect" />
          </MenubarContent>
        </MenubarMenu>

        <MenubarMenu>
          <MenubarTrigger className="text-xs px-2 py-0.5 h-6">
            View
          </MenubarTrigger>
          <MenubarContent>
            {VIEWS.map(([v, name]) => (
              <CommandMenuItem key={v} id={`view.${v}`} label={name} />
            ))}
            <MenubarSeparator />
            <CommandMenuItem id="view.focus" />
            <CommandMenuItem id="view.grid" />
          </MenubarContent>
        </MenubarMenu>

        <MenubarMenu>
          <MenubarTrigger className="text-xs px-2 py-0.5 h-6">
            Select
          </MenubarTrigger>
          <MenubarContent>
            {PICKS.map(([mode, label]) => (
              <CommandMenuItem key={mode} id={`pick.${label.toLowerCase() as Lowercase<typeof label>}`} label={label} current={selectionMode === mode} />
            ))}
          </MenubarContent>
        </MenubarMenu>
      </Menubar>

      {/* Workspaces as tabs, beside the menus (Varun 2026-11-13, the
          approved mockup): the engineer always sees which workspace they
          are in and reaches any other in one click. The list is
          lib/workspaces.ts -- one source for these tabs, the command
          palette and the saved choice. */}
      <nav
        aria-label="Workspaces"
        className="ml-2 flex items-center gap-px rounded-md bg-muted/70 p-0.5"
      >
        {WORKSPACES.map((w) => (
          <button
            key={w.id}
            type="button"
            onClick={() => setDocMode(w.id)}
            aria-current={docMode === w.id ? 'page' : undefined}
            className={cn(
              'cad-focus h-6 rounded px-2.5 text-xs transition-colors',
              docMode === w.id
                ? 'bg-background font-semibold text-foreground shadow-sm'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            {w.label}
          </button>
        ))}
      </nav>

      {/* The open documents, in the middle of the one top row. */}
      <div className="flex min-w-0 flex-1 justify-center px-2">
        <DocumentTabs inline />
      </div>

      <div className="flex items-center gap-2 px-2">
        {/* Command palette trigger. The hotkey lives in
            `lib/shortcuts.ts`; this chip is the visible affordance so
            new users discover it without having to read docs. The
            label uses ⌘ on macOS-class platforms and Ctrl elsewhere
            so the hint matches the actual modifier the OS reports. */}
        <button
          type="button"
          onClick={() => openCommandPalette()}
          title="Command palette (Ctrl/Cmd-K)"
          className="cad-focus inline-flex items-center gap-1.5 h-6 px-2 rounded border border-border/60 bg-background/40 hover:bg-accent/30 text-[11px] text-muted-foreground"
        >
          <span>Commands</span>
          <kbd className="font-mono text-[11px] text-foreground/80 border border-border/60 rounded px-1">
            {typeof navigator !== 'undefined' && /mac/i.test(navigator.platform)
              ? '⌘K'
              : 'Ctrl K'}
          </kbd>
        </button>

        {/* Document unit selector. Document-level display setting — sits
            alongside the workspace switcher because both are document-scope
            controls that live at the top-right, never competing with the
            geometry tools on the left. Changing the unit PATCHes the backend
            and bumps `unitEpoch` so every dimension/label/pin fetch re-fires
            in the new unit; the frontend performs zero conversion math. */}
        <UnitSelector />


        {/* AI provider settings. Opens the modal that renders the
            server-owned provider allowlist (allowlist.rs) and lets the
            user select/configure a mode — never fabricates a working
            provider for a build that hasn't shipped the endpoint yet.
            Lives at the foot of the left tool rail, not here: it is a
            standing surface, not a per-document control. */}

        <button
          onClick={useThemeStore.getState().toggleTheme}
          className="cad-icon-btn h-6 w-6"
          title="Toggle theme"
          aria-label="Toggle theme"
        >
          {useThemeStore((s) => s.theme) === 'dark' ? <Sun size={14} /> : <Moon size={14} />}
        </button>
        {/* Connection is a boolean, and a boolean does not need a sentence.
            This was a navy-FILLED badge reading the word "connected" — the
            loudest object in the top bar, announcing the least interesting
            fact on screen, and claiming a fill that is reserved for "this is
            the active mode". Healthy is now a bare dot; only the states worth
            interrupting for keep their words. */}
        {status === 'connected' ? (
          <span
            className="inline-block w-1.5 h-1.5 rounded-full bg-emerald-500/80"
            title="Connected to the kernel"
            aria-label="Connected to the kernel"
            role="status"
          />
        ) : (
          <Badge variant="secondary" className="text-[11px] h-4 px-1.5" role="status">
            <span
              className={`inline-block w-1.5 h-1.5 rounded-full mr-1 ${
                status === 'connecting' ? 'bg-caution animate-pulse' : 'bg-red-400'
              }`}
            />
            {status}
          </Badge>
        )}
      </div>
    </div>
  )
}
