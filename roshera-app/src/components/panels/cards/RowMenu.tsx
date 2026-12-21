import { useCallback } from 'react'
import { ContextMenu, ContextMenuHeader, ContextMenuItem, ContextMenuSeparator } from '@/components/ui/context-menu'
import {
  ArrowRight,
  ChevronDown,
  ChevronUp,
  CircleHelp,
  Eye,
  FileText,
  Pencil,
  Play,
  RefreshCw,
  Send,
  ShieldCheck,
  Square,
  Tag,
  Trash2,
  Undo2,
  X,
  type IconComponent,
} from '@/components/ui/icons'
import { menuKey, type MenuAction, type MenuItem } from '@/lib/row-menu'

/**
 * A row's right-click menu (round B3, 2026-12-21): the model from
 * `lib/row-menu.ts` drawn by the app's one context menu. Greyed items keep
 * their reason as the tooltip; a key shown on an item runs it while the menu
 * is open (`menuKey`), and only those keys do anything.
 */

const ICON: Partial<Record<MenuAction, IconComponent>> = {
  'show-step': Eye,
  'edit-step': Pencil,
  'undo-to': Undo2,
  'copy-value': FileText,
  'ask-why': CircleHelp,
  retry: RefreshCw,
  'open-detail': CircleHelp,
  dismiss: X,
  'go-to-replacement': ArrowRight,
  stop: Square,
  'plan-next': Play,
  'plan-skip': ArrowRight,
  'plan-unskip': Play,
  'plan-up': ChevronUp,
  'plan-down': ChevronDown,
  'plan-remove': Trash2,
  'open-check': ShieldCheck,
  'copy-cert': Tag,
  'ask-back': CircleHelp,
}

export interface RowMenuState {
  x: number
  y: number
}

export function RowMenu({
  at,
  header,
  items,
  onClose,
  run,
}: {
  at: RowMenuState
  header: string
  items: readonly MenuItem[]
  onClose: () => void
  /** Runs an enabled item; the menu closes after. */
  run: (id: MenuAction) => void
}) {
  const act = useCallback(
    (id: MenuAction) => {
      onClose()
      run(id)
    },
    [onClose, run],
  )
  const onKeyDown = (e: React.KeyboardEvent) => {
    const id = menuKey(items, e)
    if (id === null) return
    e.preventDefault()
    e.stopPropagation()
    act(id)
  }
  return (
    <ContextMenu x={at.x} y={at.y} onClose={onClose} aria-label={header}>
      <div onKeyDown={onKeyDown}>
        <ContextMenuHeader>{header}</ContextMenuHeader>
        {items.map((it) => {
          const Icon = it.id.startsWith('answer:') ? Send : ICON[it.id]
          return (
            <div key={it.id}>
              {it.rule && <ContextMenuSeparator />}
              <ContextMenuItem
                onClick={() => act(it.id)}
                disabled={!it.enabled}
                danger={it.danger}
                title={it.why}
                shortcut={it.enabled ? it.shortcut : undefined}
              >
                {Icon && <Icon size={13} className="shrink-0" />}
                <span className="whitespace-nowrap">{it.label}</span>
              </ContextMenuItem>
            </div>
          )
        })}
      </div>
    </ContextMenu>
  )
}

/** Where a right-click opened a menu: at the pointer. */
export function menuAt(e: React.MouseEvent): RowMenuState {
  e.preventDefault()
  e.stopPropagation()
  return { x: e.clientX, y: e.clientY }
}
