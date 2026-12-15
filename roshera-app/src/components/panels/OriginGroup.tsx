/**
 * The browser's reference geometry as SolidCraft's browser shows it: an
 * Origin folder -- the origin point, the three planes, the three axes, and
 * any datum a person made -- in the same rows as the parts below it, each
 * with its eye. It was a "datums" row over ASCII tree lines and camel-case
 * names ("├─ FrontPlane"), the one part of the browser that read like a debug
 * dump. Planes and axes wear the viewport's colours: XY blue, XZ green, YZ
 * red; X red, Y green, Z blue.
 */
import { useState } from 'react'
import { cn } from '@/lib/utils'
import { ChevronDown, ChevronRight, Eye, EyeOff, Plus } from '@/components/ui/icons'
import { datumLabel } from '@/lib/datum-label'
import type { DatumDto } from '@/lib/datums-feed'

const PLANE_COLOUR: Record<string, string> = { xy: '#2563eb', xz: '#16a34a', yz: '#dc2626' }
const AXIS_COLOUR: Record<string, string> = { x: '#dc2626', y: '#16a34a', z: '#2563eb' }

/** A datum's small mark: a ring with a cross for the origin, a tilted sheet
 *  for a plane, an arrow for an axis. */
function DatumMark({ d }: { d: DatumDto }) {
  if (d.kind === 'origin') {
    return (
      <svg width={14} height={14} viewBox="0 0 14 14" aria-hidden className="shrink-0">
        <circle cx={7} cy={7} r={4.5} fill="none" stroke="currentColor" strokeWidth={1.4} />
        <path d="M7 1.5 V12.5 M1.5 7 H12.5" stroke="currentColor" strokeWidth={1.2} />
      </svg>
    )
  }
  if (d.kind === 'plane') {
    const c = PLANE_COLOUR[d.plane_orientation ?? ''] ?? '#64748b'
    return (
      <svg width={14} height={14} viewBox="0 0 14 14" aria-hidden className="shrink-0">
        <path d="M4 3 H13 L10 11 H1 Z" fill={c} fillOpacity={0.18} stroke={c} strokeWidth={1.3} strokeLinejoin="round" />
      </svg>
    )
  }
  const c = AXIS_COLOUR[d.axis_direction ?? ''] ?? '#64748b'
  return (
    <svg width={14} height={14} viewBox="0 0 14 14" aria-hidden className="shrink-0">
      <path d="M2 12 L12 2 M12 2 H7.5 M12 2 V6.5" fill="none" stroke={c} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  )
}

function EyeButton({ label, visible, onToggle }: { label: string; visible: boolean; onToggle: () => void }) {
  return (
    <button
      type="button"
      aria-label={visible ? `Hide ${label}` : `Show ${label}`}
      onClick={(e) => {
        e.stopPropagation()
        onToggle()
      }}
      className={cn('cad-focus hit-24 shrink-0 text-muted-foreground hover:text-foreground', visible && 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100')}
    >
      {visible ? <Eye size={12} /> : <EyeOff size={12} />}
    </button>
  )
}

export function OriginGroup({
  datums,
  selectedIds,
  onSelect,
  onToggleVisibility,
  onAdd,
  onContextMenu,
}: {
  datums: DatumDto[]
  selectedIds: ReadonlySet<string>
  onSelect: (id: string, additive: boolean) => void
  /** `datum:group` for the whole folder, `datum:<id>` for one. */
  onToggleVisibility: (id: string) => void
  /** Make a new plane, axis or point. */
  onAdd: () => void
  onContextMenu: (e: React.MouseEvent, d: DatumDto) => void
}) {
  // Folded by default, as established browsers keep the origin.
  const [open, setOpen] = useState(false)
  if (datums.length === 0) return null
  const anyVisible = datums.some((d) => d.visible)
  return (
    <div role="group" aria-label="Origin">
      <div
        role="treeitem"
        aria-expanded={open}
        aria-selected={false}
        tabIndex={0}
        onClick={() => setOpen((o) => !o)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || ((e.key === 'ArrowRight') !== open && (e.key === 'ArrowRight' || e.key === 'ArrowLeft'))) setOpen((o) => !o)
        }}
        title="The origin, the three planes and the three axes -- and any plane, axis or point you made"
        className={cn('group flex h-6 items-center gap-1.5 rounded px-1.5 cursor-default outline-none', 'cad-row-hover focus-visible:ring-1 focus-visible:ring-ring', !anyVisible && 'opacity-50')}
      >
        <span className="shrink-0 text-muted-foreground">{open ? <ChevronDown size={11} /> : <ChevronRight size={11} />}</span>
        <svg width={16} height={16} viewBox="0 0 16 16" aria-hidden className="shrink-0 text-muted-foreground">
          <path d="M3 13 V3 M3 13 H13 M3 13 L9 7" fill="none" stroke="currentColor" strokeWidth={1.4} strokeLinecap="round" />
        </svg>
        <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-foreground">Origin</span>
        <button
          type="button"
          aria-label="New plane, axis or point"
          title="New plane, axis or point"
          onClick={(e) => {
            e.stopPropagation()
            onAdd()
          }}
          className="cad-focus hit-24 shrink-0 text-muted-foreground opacity-0 hover:text-foreground group-hover:opacity-100 focus-visible:opacity-100"
        >
          <Plus size={12} />
        </button>
        <EyeButton label="the origin, planes and axes" visible={anyVisible} onToggle={() => onToggleVisibility('datum:group')} />
      </div>
      {open &&
        datums.map((d) => {
          const id = `datum:${d.id}`
          const label = datumLabel(d)
          const selected = selectedIds.has(id)
          return (
            <div
              key={id}
              role="treeitem"
              aria-selected={selected}
              tabIndex={0}
              onClick={(e) => onSelect(id, e.shiftKey || e.ctrlKey || e.metaKey)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') onSelect(id, false)
              }}
              onContextMenu={(e) => onContextMenu(e, d)}
              title={d.is_default ? `${label} -- part of every document` : label}
              className={cn(
                'group flex h-6 items-center gap-1.5 rounded py-0 pl-7 pr-1.5 cursor-default outline-none',
                'cad-row-hover focus-visible:ring-1 focus-visible:ring-ring',
                selected && 'cad-row-selected',
                !d.visible && 'opacity-50',
              )}
            >
              <DatumMark d={d} />
              <span className="min-w-0 flex-1 truncate text-[12px] text-foreground/90">{label}</span>
              <EyeButton label={label} visible={d.visible} onToggle={() => onToggleVisibility(id)} />
            </div>
          )
        })}
    </div>
  )
}
