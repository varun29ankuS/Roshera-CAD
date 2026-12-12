/**
 * A menu item that IS a registry command (U1): its one label, its shortcut,
 * and -- when it cannot run here -- the plain-words reason, shown in the row
 * (a native `disabled` item drops its tooltip; the reason is what the
 * engineer needs). Choosing it goes through `runCommand`, so a menu does
 * exactly what the key, the palette and the agent do.
 */

import { MenubarItem, MenubarShortcut } from '@/components/ui/menubar'
import { availability } from '@/lib/commands/core'
import { catalogEntry, type CommandId } from '@/lib/commands/catalog'
import { appState, runCommand } from '@/lib/commands/app'
import { cn } from '@/lib/utils'

export function CommandMenuItem({
  id,
  label,
  destructive = false,
  current = false,
}: {
  id: CommandId
  /** A shorter label where the menu already says what it is ("STEP" under
   *  Export); the registry's label otherwise. */
  label?: string
  destructive?: boolean
  /** The command's state is the current one (the active pick mode). */
  current?: boolean
}) {
  const entry = catalogEntry(id)
  if (!entry) return null
  // Read when the menu opens: menus mount their items on open.
  const reason = availability(entry, appState())
  return (
    <MenubarItem
      variant={destructive ? 'destructive' : 'default'}
      aria-disabled={reason !== null || undefined}
      title={reason ?? undefined}
      className={cn(current && 'bg-accent', reason !== null && 'opacity-60')}
      onClick={() => void runCommand(id)}
    >
      <span className="flex min-w-0 flex-col">
        <span>{label ?? entry.label}</span>
        {reason && <span className="text-[11px] text-muted-foreground">{reason}</span>}
      </span>
      {entry.shortcuts?.[0] && <MenubarShortcut>{entry.shortcuts[0]}</MenubarShortcut>}
    </MenubarItem>
  )
}
