/**
 * The ribbon (U1 slice 2b), generated from the command registry: the layout
 * is `lib/commands/ribbon.ts`; a tool's label, icon, key and the reason it
 * cannot run come from its command.
 *
 * Behaviour, from operating SolidCraft 0.62 (2026-12-12,
 * `.scratch-solidcraft/study.md` + `catalog.md`), kept uncluttered:
 *  - a group shows its buttons; the ▾ beside its label opens the rest of
 *    the group (only what is not on the ribbon), in sections, every row with its key and -- when it cannot run --
 *    why (an unavailable command is `aria-disabled` with its reason, never a
 *    native `disabled`, which would drop the reason);
 *  - a sketch brings its own coloured tab, ending in an Exit group pinned at
 *    the right; finishing it brings back the tab you were on;
 *  - menus open and close on click (SolidCraft's hover-follow is an opt-in,
 *    off by default).
 *
 * It replaces the old left tool rail (`ToolBar`) and the sketch bench's rail
 * (`SketchBenchRail`), which each defined their tools a second time.
 */

import { memo, useEffect, useRef, useState } from 'react'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { ChevronDown } from '@/components/ui/icons'
import { availability } from '@/lib/commands/core'
import { catalogEntry, type CommandId } from '@/lib/commands/catalog'
import { runCommand } from '@/lib/commands/app'
import { ribbonTabs, RIBBON_LABEL, type RibbonGroup } from '@/lib/commands/ribbon'
import { capFace, faceLayout, menuBeyondFace } from '@/lib/commands/group-menu'
import { cn } from '@/lib/utils'
import { CommandIcon, useAppState, useCommandOn } from '@/components/commands/command-ui'

/** A command's tooltip: its label and key, and why it cannot run now. */
function tooltip(id: CommandId, reason: string | null): string {
  const entry = catalogEntry(id)
  const key = entry?.shortcuts?.[0]
  const name = `${entry?.label ?? id}${key ? ` (${key})` : ''}`
  return reason ? `${name}\n${reason}` : name
}

/** The ribbon button's label: its short ribbon name, else the command's. */
function buttonLabel(id: CommandId): string {
  return RIBBON_LABEL[id] ?? catalogEntry(id)?.label ?? id
}

/** Rows that remove something read red, as SolidCraft's Delete and Remove do. */
const destructive = (id: CommandId) => id.endsWith('.delete') || id === 'file.delete-all-parts'

/**
 * One ribbon button. It redraws only when its own answer changes -- whether
 * it can run, and whether it is the tool in force -- not on every change to
 * the app state: a sketch click changes that state several times, and every
 * button redrawn each time made the click stall (2026-12-14, Varun: "ours
 * feels laggy").
 */
const ToolButton = memo(function ToolButton({
  id,
  reason,
  pressed,
  small = false,
}: {
  id: CommandId
  reason: string | null
  pressed: boolean
  /** A small button: the icon beside its label, three to a column. */
  small?: boolean
}) {
  return (
    <button
      type="button"
      aria-disabled={reason !== null || undefined}
      aria-pressed={pressed || undefined}
      title={tooltip(id, reason)}
      onClick={() => void runCommand(id)}
      className={cn(
        'cad-focus rounded-md leading-tight transition-colors',
        small
          ? 'flex h-6 items-center gap-1.5 px-1.5 text-[11.5px]'
          : 'flex min-w-14 flex-col items-center gap-[3px] px-1.5 pb-1 pt-[5px] text-[11.5px]',
        pressed ? 'bg-accent text-foreground shadow-[inset_0_0_0_1px_var(--border)]' : 'text-foreground/80 hover:bg-accent/60',
        id === 'sketch.finish' && reason === null && 'text-emerald-700 dark:text-emerald-300',
        reason !== null && 'opacity-45',
      )}
    >
      {/* Large 30 px, small 20 px (Varun 2026-12-15: "tool icons are a bit too
          small... increase size by 20% at least"). */}
      <CommandIcon id={id} size={small ? 20 : 30} />
      <span className={cn('whitespace-nowrap', !small && 'text-center')}>{buttonLabel(id)}</span>
    </button>
  )
})

/** The ▾ beside a group's label: the group's tools NOT on the ribbon, in
 *  sections (`lib/commands/group-menu`). The list is built only while it is
 *  open: a closed menu redrawn on every state change was most of a sketch
 *  click's stall. */
const GroupMenu = memo(function GroupMenu({ group }: { group: RibbonGroup }) {
  const [open, setOpen] = useState(false)
  return (
    <DropdownMenu open={open} onOpenChange={(next) => setOpen(next)}>
      <DropdownMenuTrigger
        aria-label={`All ${group.label} tools`}
        className="cad-focus flex items-center gap-0.5 rounded px-1 text-[11px] text-muted-foreground hover:bg-accent/60 hover:text-foreground aria-expanded:bg-accent aria-expanded:text-foreground"
      >
        {group.label}
        <ChevronDown size={10} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-auto max-w-[min(30rem,90vw)] p-2">
        {open && <GroupMenuItems group={group} />}
      </DropdownMenuContent>
    </DropdownMenu>
  )
})

/** An open group's drawer -- the tools beyond the ribbon, as tiles in the
 *  group's sections; a tool that cannot run now is faded and says why. */
function GroupMenuItems({ group }: { group: RibbonGroup }) {
  const state = useAppState()
  return (
    <>
      {menuBeyondFace(group).map((section, i) => (
        <DropdownMenuGroup key={section.title ?? i}>
          {i > 0 && <DropdownMenuSeparator />}
          {section.title && <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.08em]">{section.title}</DropdownMenuLabel>}
          <div className="grid grid-cols-4 gap-1">
            {section.ids.map((id) => {
              const entry = catalogEntry(id)
              if (!entry) return null
              const reason = availability(entry, state)
              const key = entry.shortcuts?.[0]
              return (
                <DropdownMenuItem
                  key={id}
                  variant={destructive(id) ? 'destructive' : 'default'}
                  aria-disabled={reason !== null || undefined}
                  title={`${entry.label}${key ? ` (${key})` : ''}${reason ? `\n${reason}` : ''}`}
                  onClick={() => void runCommand(id)}
                  className={cn(
                    // The menu's own rule shrinks any icon to 16 px; a tile's is 34.
                    'flex h-[78px] w-[108px] flex-col items-center justify-center gap-1 px-1 text-center text-[11px] leading-tight whitespace-normal [&_svg]:size-[34px]!',
                    reason !== null && 'opacity-50',
                  )}
                >
                  <CommandIcon id={id} size={34} />
                  <span className="line-clamp-2">{entry.label}</span>
                </DropdownMenuItem>
              )
            })}
          </div>
        </DropdownMenuGroup>
      ))}
    </>
  )
}

/** No cap: every group shows its whole face. */
const FULL_FACE = 99

/** A group with its face capped (capFace), the same object each time for the
 *  same group and cap, so a group's arrow (memo) is not redrawn on every
 *  change to the app state. The Exit group (Finish, Cancel) is never capped. */
const CAPPED = new WeakMap<RibbonGroup, Map<number, RibbonGroup>>()
function cappedGroup(g: RibbonGroup, cap: number): RibbonGroup {
  if (g.label === 'Exit' || cap >= FULL_FACE) return g
  let byCap = CAPPED.get(g)
  if (!byCap) {
    byCap = new Map()
    CAPPED.set(g, byCap)
  }
  let out = byCap.get(cap)
  if (!out) {
    out = { ...g, shown: capFace(g.shown, cap) }
    byCap.set(cap, out)
  }
  return out
}

export function Ribbon() {
  const state = useAppState()
  const on = useCommandOn()
  const tabs = ribbonTabs(state.context)
  // The tab you chose in the Part workspace; a sketch's own tab stands in for
  // it while the sketch is open, and this one is there again after.
  const [chosen, setChosen] = useState(tabs[0].id)
  const tab = tabs.find((t) => t.id === chosen) ?? tabs[0]

  // Everything on one screen, no sideways scroll (Varun 2026-12-15): when a
  // tab's tools do not fit, each group keeps fewer small buttons on the face
  // (capFace) -- the rest are in its arrow -- one step at a time until the row
  // fits. Measured by a resize observer on the row and its content; it starts
  // over when the tab, the workspace or the window width changes.
  const [width, setWidth] = useState(() => (typeof window === 'undefined' ? 0 : window.innerWidth))
  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth)
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])
  const fitKey = `${state.context}:${tab.id}:${width}`
  const [fit, setFit] = useState<{ key: string; cap: number }>({ key: '', cap: FULL_FACE })
  const cap = fit.key === fitKey ? fit.cap : FULL_FACE
  const tabGroups = tab.groups
  const groups = tabGroups.map((g) => cappedGroup(g, cap))
  const rowRef = useRef<HTMLDivElement>(null)
  const contentRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const row = rowRef.current
    const content = contentRef.current
    if (!row || !content || typeof ResizeObserver === 'undefined') return
    const check = () => {
      if (content.scrollWidth > row.clientWidth + 1) {
        setFit((f) => {
          const now = f.key === fitKey ? f.cap : FULL_FACE
          const most = Math.max(0, ...tabGroups.map((g) => g.shown.length - 2))
          const next = now >= most ? most - 1 : now - 1
          return next < -1 ? f : { key: fitKey, cap: next }
        })
      }
    }
    const ro = new ResizeObserver(check)
    ro.observe(row)
    ro.observe(content)
    check()
    return () => ro.disconnect()
  }, [fitKey, tabGroups])

  return (
    <div className="border-b border-border bg-card" role="toolbar" aria-label="Tools">
      <div role="tablist" aria-label="Tool tabs" className="flex h-8 items-end gap-1 px-3">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={t.id === tab.id}
            onClick={() => setChosen(t.id)}
            className={cn(
              'cad-focus relative h-7 px-2.5 text-[13px] transition-colors',
              t.id === tab.id
                ? cn(
                    'font-medium after:absolute after:inset-x-2 after:bottom-0 after:h-0.5',
                    t.contextual ? 'text-emerald-700 after:bg-emerald-500 dark:text-emerald-300' : 'text-foreground after:bg-primary',
                  )
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            {t.label}
          </button>
        ))}
      </div>
      <div
        key={`${state.context}:${tab.id}`}
        role="tabpanel"
        aria-label={tab.label}
        ref={rowRef}
        // A tab or workspace change fades its tools in (index.css cad-fade).
        className="cad-fade h-[98px] overflow-hidden px-2 pb-1"
      >
        <div ref={contentRef} className="flex h-full w-max min-w-full items-stretch">
        {groups.map((g) => {
          // The Exit group (Finish, Cancel) keeps its place at the right.
          const exit = g.label === 'Exit'
          // The ▾ lists only what is not on the ribbon; none, no ▾.
          const more = menuBeyondFace(g).length > 0
          return (
            <section
              key={g.label}
              aria-label={g.label}
              className={cn('flex shrink-0 flex-col items-center border-border px-1', exit ? 'ml-auto border-l' : 'border-r')}
            >
              <div className="flex flex-1 items-start gap-0.5 pt-1">
                {(() => {
                  // The first tools large; the rest small, three to a column.
                  const { large, small } = faceLayout(g.shown)
                  const button = (id: CommandId, isSmall: boolean) => {
                    const entry = catalogEntry(id)
                    return entry ? <ToolButton key={id} id={id} reason={availability(entry, state)} pressed={on(id)} small={isSmall} /> : null
                  }
                  return (
                    <>
                      {large.map((id) => button(id, false))}
                      {small.length > 0 && <div className="grid grid-flow-col grid-rows-3 gap-x-0.5">{small.map((id) => button(id, true))}</div>}
                    </>
                  )
                })()}
              </div>
              {more ? <GroupMenu group={g} /> : <span className="px-1 text-[11px] text-muted-foreground">{g.label}</span>}
            </section>
          )
        })}
        </div>
      </div>
    </div>
  )
}
