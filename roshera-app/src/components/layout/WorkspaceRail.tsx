/**
 * The workspace rail (the approved screens artifact): Part, Assembly,
 * Drawing, Simulate and DFM down the left edge, each with its icon, the one
 * you are in filled. Each is the registry's `workspace.*` command, as the
 * palette and the agent switch them. It replaces the workspace tabs in the
 * top bar and the old rail's DFM and Drawing buttons.
 */

import { WORKSPACES } from '@/lib/workspaces'
import { runCommand } from '@/lib/commands/app'
import { cn } from '@/lib/utils'
import { CommandIcon, useCommandOn } from '@/components/commands/command-ui'

/** The artifact's order: the modelling workspaces, then the checks. */
const ORDER = ['part', 'assembly', 'drawing', 'simulate', 'dfm'] as const

export function WorkspaceRail() {
  const on = useCommandOn()
  const workspaces = ORDER.map((id) => WORKSPACES.find((w) => w.id === id)).filter((w) => w !== undefined)
  return (
    <nav aria-label="Workspaces" className="flex w-[68px] shrink-0 flex-col items-center gap-1 border-r border-border bg-card py-2">
      {workspaces.map((w) => {
        const id = `workspace.${w.id}` as const
        const current = on(id)
        return (
          <button
            key={w.id}
            type="button"
            aria-current={current ? 'page' : undefined}
            title={`Switch to ${w.label}`}
            onClick={() => void runCommand(id)}
            className={cn(
              'cad-focus flex w-14 flex-col items-center gap-1 rounded-lg py-2 text-[11.5px] transition-colors',
              current ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground',
            )}
          >
            <CommandIcon id={id} size={24} />
            {w.label}
          </button>
        )
      })}
    </nav>
  )
}
