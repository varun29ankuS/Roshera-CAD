import { runCommand } from '@/lib/commands/app'
import { EXPORTS } from '@/lib/commands/catalog'
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { SketchBenchRail } from '@/components/sketch/SketchBenchRail'
import { createPortal } from 'react-dom'
import {
  MousePointer2,
  Ruler,
  FileDown,
  FileUp,
  ToolIcons,
  type IconProps,
  type LucideIcon,
} from '@/components/ui/icons'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { useSceneStore } from '@/stores/scene-store'
import { cn } from '@/lib/utils'
import { AgentButton } from '@/components/settings/ProviderSettingsDialog'

// ─── Types ──────────────────────────────────────────────────────────

interface ToolItem {
  icon: LucideIcon
  label: string
  shortcut?: string
  action: () => void
  active?: boolean
}

interface ToolSection {
  label: string
  items: ToolItem[]
}

interface ToolGroup {
  id: string
  icon: LucideIcon
  tooltip: string
  sections: ToolSection[]
}

// ─── Flyout group — pure CSS hover, no timers ────────────────────

/** One entry of the rail: a heading, a tool, or a tool with variants. */
type RailEntry =
  | { kind: 'cap'; label: string }
  | { kind: 'tool'; item: ToolItem }
  | { kind: 'group'; group: ToolGroup; label: string }

const RAIL_BUTTON =
  'cad-focus relative flex w-[52px] shrink-0 flex-col items-center gap-px rounded-md py-[3px] transition-colors cursor-pointer'

/** A tool on the rail: its icon and name; amber when it is the active tool. */
function RailTool({ item }: { item: ToolItem }) {
  return (
    <button
      type="button"
      onClick={item.action}
      title={item.shortcut ? `${item.label} · ${item.shortcut}` : item.label}
      aria-label={item.label}
      aria-pressed={item.active || undefined}
      className={cn(
        RAIL_BUTTON,
        item.active ? 'bg-[var(--cad-selected-wash)] text-foreground' : 'text-foreground/85 hover:bg-accent',
      )}
    >
      <item.icon size={22} />
      <span className="w-full truncate text-center text-[11px] leading-tight">{item.label}</span>
    </button>
  )
}

/** DFM: a part checked against a process's rules (drawn in the tool icons'
 *  style: yellow body, ink outline, a green tick). */
function DfmIcon({ size = 24, className }: IconProps) {
  return (
    <svg width={Number(size)} height={Number(size)} viewBox="0 0 28 28" className={className} aria-hidden="true">
      <rect x="5" y="7" width="18" height="14" rx="2" fill="#F2A516" stroke="currentColor" strokeWidth="1.4" />
      <path d="M9 11h10M9 14h7M9 17h5" stroke="currentColor" strokeWidth="1.4" />
      <circle cx="21" cy="20" r="4" fill="#3A9B5C" stroke="currentColor" strokeWidth="1.2" />
      <path d="M19.3 20l1.2 1.2 2.2-2.4" fill="none" stroke="#fff" strokeWidth="1.2" />
    </svg>
  )
}

/** Drawing: a sheet with a view and a title block. */
function DrawingIcon({ size = 24, className }: IconProps) {
  return (
    <svg width={Number(size)} height={Number(size)} viewBox="0 0 28 28" className={className} aria-hidden="true">
      <rect x="5" y="4" width="18" height="20" rx="1.5" fill="#fff" stroke="currentColor" strokeWidth="1.4" />
      <rect x="8" y="8" width="7" height="6" fill="#F2A516" stroke="currentColor" strokeWidth="1" />
      <path d="M8 18h12M17 9h3M17 12h3" stroke="currentColor" strokeWidth="1.2" />
    </svg>
  )
}

function FlyoutGroup({ group, label, openId, onToggle }: {
  group: ToolGroup
  label: string
  openId: string | null
  onToggle: (id: string) => void
}) {
  const anyActive = group.sections.some((s) => s.items.some((i) => i.active))
  const isOpen = openId === group.id
  const triggerRef = useRef<HTMLButtonElement>(null)
  const [pos, setPos] = useState({ top: 0, left: 0 })

  useLayoutEffect(() => {
    if (isOpen && triggerRef.current) {
      const rect = triggerRef.current.getBoundingClientRect()
      setPos({ top: rect.top, left: rect.right + 4 })
    }
  }, [isOpen])

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => onToggle(group.id)}
        className={cn(
          RAIL_BUTTON,
          isOpen && 'bg-accent text-foreground',
          anyActive && !isOpen && 'bg-[var(--cad-selected-wash)] text-foreground',
          !anyActive && !isOpen && 'text-foreground/85 hover:bg-accent',
        )}
        title={group.tooltip}
        aria-label={group.tooltip}
        aria-expanded={isOpen}
      >
        <group.icon size={22} />
        <span className="w-full truncate text-center text-[11px] leading-tight">{label}</span>
        {/* Variants inside: the small corner mark, as CAD toolbars show it. */}
        <span aria-hidden className="absolute right-1 top-1 text-[8px] leading-none text-muted-foreground">▸</span>
      </button>

      {/* Portal to body so Three.js canvas cannot intercept pointer events */}
      {isOpen && createPortal(
        <div
          data-flyout-portal
          className="fixed z-[9999]"
          style={{ top: pos.top, left: pos.left }}
        >
          <div className="cad-panel-floating min-w-[180px] py-1 rounded-lg">
          {group.sections.map((section, si) => (
            <div key={section.label}>
              {si > 0 && <div className="h-px bg-border/40 mx-2 my-1" />}
              <div className="px-3 py-1 text-[11px] uppercase tracking-widest text-muted-foreground/50 font-medium">
                {section.label}
              </div>
              {section.items.map((item) => (
                <button
                  key={item.label}
                  onClick={() => { item.action(); onToggle('') }}
                  className={cn(
                    'flex items-center gap-2.5 w-full px-3 py-1.5 text-xs transition-colors',
                    item.active
                      ? 'bg-primary/15 text-primary'
                      : 'text-foreground/80 hover:bg-accent hover:text-foreground',
                  )}
                >
                  <item.icon size={22} className="shrink-0" />
                  <span className="flex-1 text-left">{item.label}</span>
                  {item.shortcut && (
                    <span className="text-[11px] text-muted-foreground/50 font-mono">{item.shortcut}</span>
                  )}
                </button>
              ))}
            </div>
          ))}
          </div>
        </div>,
        document.body,
      )}
    </div>
  )
}

// ─── Main toolbar ───────────────────────────────────────────────────

export function ToolBar() {
  const activeTool = useSceneStore((s) => s.activeTool)
  const selectionMode = useSceneStore((s) => s.selectionMode)
  const selectedIds = useSceneStore((s) => s.selectedIds)
  const docMode = useDocModeStore((s) => s.mode)
  const showDimensions = useSceneStore((s) => s.showDimensions)
  const [openId, setOpenId] = useState<string | null>(null)
  const toolbarRef = useRef<HTMLDivElement>(null)
  const benchOpen = useSketchBench((s) => s.sketchId !== null)

  const handleToggle = useCallback((id: string) => {
    setOpenId((prev) => (prev === id ? null : id))
  }, [])

  // Close flyout on click outside toolbar + flyout portal
  useEffect(() => {
    if (!openId) return
    function onPointerDown(e: PointerEvent) {
      const target = e.target as HTMLElement
      // Keep open if clicking inside toolbar or inside a portal flyout
      if (toolbarRef.current?.contains(target)) return
      if (target.closest('[data-flyout-portal]')) return
      setOpenId(null)
    }
    document.addEventListener('pointerdown', onPointerDown, true)
    return () => document.removeEventListener('pointerdown', onPointerDown, true)
  }, [openId])

  // Escape closes an open flyout, as any menu.
  useEffect(() => {
    if (!openId) return
    function onKey(e: KeyboardEvent) {
      if (e.key === 'Escape') setOpenId(null)
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [openId])

  // A flyout belongs to the workspace it was opened in: switching workspace
  // closes it (the Part toolbar is parked under Drawing, its flyout was not).
  useEffect(() => {
    setOpenId(null)
  }, [docMode])

  // THE RAIL (Varun 2026-11-13, the approved mockup): the tools themselves
  // under small headings, not six category buttons that each had to be
  // opened. A tool with variants opens a fly-out (▸). Only tools that work
  // are listed; the "isn't wired up yet" entries (Revolve, Loft, Sweep,
  // Hole, Thread, Rib, Offset, Split, Draft, Rectangular pattern, Copy) are
  // gone until they are built.
  const selectGroup: ToolGroup = {
    id: 'interact',
    icon: MousePointer2,
    tooltip: 'Select, move and rotate; what a click picks',
    sections: [
      {
        label: 'Tool',
        items: [
          { icon: MousePointer2, label: 'Select', shortcut: 'V', active: activeTool === 'select', action: () => void runCommand('tool.select') },
          { icon: ToolIcons.translate, label: 'Move', shortcut: 'G', active: activeTool === 'translate', action: () => void runCommand('tool.move') },
          { icon: ToolIcons.rotate, label: 'Rotate', shortcut: 'R', active: activeTool === 'rotate', action: () => void runCommand('tool.rotate') },
        ],
      },
      {
        label: 'Pick',
        items: [
          { icon: ToolIcons.selectObject, label: 'Part', shortcut: '1', active: selectionMode === 'object', action: () => void runCommand('pick.part') },
          { icon: ToolIcons.selectFace, label: 'Face', shortcut: '2', active: selectionMode === 'face', action: () => void runCommand('pick.face') },
          { icon: ToolIcons.selectEdge, label: 'Edge', shortcut: '3', active: selectionMode === 'edge', action: () => void runCommand('pick.edge') },
          { icon: ToolIcons.selectVertex, label: 'Vertex', shortcut: '4', active: selectionMode === 'vertex', action: () => void runCommand('pick.vertex') },
        ],
      },
    ],
  }
  const filletGroup: ToolGroup = {
    id: 'fillet',
    icon: ToolIcons.fillet,
    tooltip: 'Fillet: round edges',
    sections: [
      {
        label: 'Fillet',
        items: [
          { icon: ToolIcons.fillet, label: 'Fillet', action: () => void runCommand('model.fillet') },
          { icon: ToolIcons.fillet, label: 'Per-edge radii', action: () => void runCommand('model.fillet-variable') },
          { icon: ToolIcons.fillet, label: 'Linear start → end', action: () => void runCommand('model.fillet-linear') },
          { icon: ToolIcons.fillet, label: 'Per-station', action: () => void runCommand('model.fillet-stations') },
        ],
      },
    ],
  }
  const patternGroup: ToolGroup = {
    id: 'pattern',
    icon: ToolIcons.circularPattern,
    tooltip: 'Pattern and mirror',
    sections: [
      {
        label: 'Pattern',
        items: [
          { icon: ToolIcons.circularPattern, label: 'Circular pattern', action: () => void runCommand('pattern.circular') },
          { icon: ToolIcons.linearPattern, label: 'Linear pattern', action: () => void runCommand('pattern.linear') },
          { icon: ToolIcons.mirror, label: 'Mirror', action: () => void runCommand('pattern.mirror') },
        ],
      },
    ],
  }
  const booleanGroup: ToolGroup = {
    id: 'boolean',
    icon: ToolIcons.union,
    tooltip: 'Combine parts',
    sections: [
      {
        label: 'Boolean',
        items: [
          { icon: ToolIcons.union, label: 'Union', action: () => void runCommand('boolean.union') },
          { icon: ToolIcons.subtract, label: 'Subtract', action: () => void runCommand('boolean.subtract') },
          { icon: ToolIcons.intersect, label: 'Intersect', action: () => void runCommand('boolean.intersect') },
        ],
      },
    ],
  }
  const createGroup: ToolGroup = {
    id: 'create',
    icon: ToolIcons.box,
    tooltip: 'Create a primitive or start a sketch shape',
    sections: [
      {
        label: 'Primitives',
        items: [
          { icon: ToolIcons.box, label: 'Box', action: () => void runCommand('create.box') },
          { icon: ToolIcons.cylinder, label: 'Cylinder', action: () => void runCommand('create.cylinder') },
          { icon: ToolIcons.sphere, label: 'Sphere', action: () => void runCommand('create.sphere') },
          { icon: ToolIcons.cone, label: 'Cone', action: () => void runCommand('create.cone') },
          { icon: ToolIcons.torus, label: 'Torus', action: () => void runCommand('create.torus') },
        ],
      },
    ],
  }
  const inspectGroup: ToolGroup = {
    id: 'inspect',
    icon: ToolIcons.massProperties,
    tooltip: 'Inspect the part',
    sections: [
      {
        label: 'Inspect',
        items: [
          {
            icon: ToolIcons.measure,
            label: 'Dimensions',
            active: (() => {
              // The toggle acts on the single selected object. Show active
              // when exactly one object is selected and its dimensions are on.
              const [singleId] = selectedIds.size === 1 ? Array.from(selectedIds) : [undefined]
              return singleId !== undefined && showDimensions.has(singleId)
            })(),
            action: () => void runCommand('inspect.dimensions'),
          },
          { icon: Ruler, label: 'Distance (bounds)', action: () => void runCommand('inspect.distance') },
          { icon: ToolIcons.massProperties, label: 'Mass properties', action: () => void runCommand('inspect.mass') },
          { icon: ToolIcons.interference, label: 'Interference', action: () => void runCommand('inspect.interference') },
        ],
      },
    ],
  }
  const exportGroup: ToolGroup = {
    id: 'export',
    icon: FileDown,
    tooltip: 'Export the part',
    sections: [
      {
        label: 'Export',
        items: [
          // The registry's export (lib/commands): one implementation for
          // the rail, the menu, the palette and the agent.
          ...EXPORTS.map((fmt) => ({ icon: FileDown, label: fmt, action: () => void runCommand(`file.export.${fmt.toLowerCase() as Lowercase<typeof fmt>}`) })),
        ],
      },
    ],
  }
  const tool = (item: ToolItem): RailEntry => ({ kind: 'tool', item })
  const flyout = (group: ToolGroup, label: string): RailEntry => ({ kind: 'group', group, label })
  const rail: RailEntry[] = [
    flyout(selectGroup, 'Select'),
    { kind: 'cap', label: 'MODEL' },
    // The sketch workbench (constraint sketcher); right-click a face to sketch on it.
    tool({ icon: ToolIcons.sketch, label: 'Sketch', shortcut: 'K', action: () => void runCommand('sketch.new') }),
    tool({
      icon: ToolIcons.extrude,
      label: 'Extrude',
      // Pick a face, type a distance (ExtrudePanel); a sketch still extrudes
      // from Sketch → Finish.
      action: () => void runCommand('model.extrude'),
    }),
    flyout(filletGroup, 'Fillet'),
    tool({ icon: ToolIcons.chamfer, label: 'Chamfer', action: () => void runCommand('model.chamfer') }),
    tool({ icon: ToolIcons.shell, label: 'Shell', action: () => void runCommand('model.shell') }),
    flyout(patternGroup, 'Pattern'),
    flyout(booleanGroup, 'Boolean'),
    flyout(createGroup, 'Create'),
    { kind: 'cap', label: 'CHECK' },
    tool({ icon: ToolIcons.measure, label: 'Measure', shortcut: 'M', action: () => void runCommand('inspect.measure') }),
    tool({ icon: ToolIcons.section, label: 'Section', action: () => void runCommand('inspect.section') }),
    flyout(inspectGroup, 'Inspect'),
    { kind: 'cap', label: 'MAKE' },
    tool({ icon: DfmIcon, label: 'DFM', active: docMode === 'dfm', action: () => void runCommand('workspace.dfm') }),
    tool({ icon: DrawingIcon, label: 'Drawing', action: () => void runCommand('workspace.drawing') }),
    // Import is its own button (Varun 2026-11-19: "I only see export in make
    // toolbar" -- it was the second section of the Export flyout). Opens the
    // StepImportDropzone's file picker, which also takes drag-and-drop.
    tool({
      icon: FileUp,
      label: 'Import',
      action: () => void runCommand('file.import-step'),
    }),
    flyout(exportGroup, 'Export'),
  ]

  // While a sketch is open its tools replace the part tools.
  if (benchOpen) return <SketchBenchRail />

  return (
    <>
      <div ref={toolbarRef} className="flex w-[60px] flex-col items-center border-r border-border bg-background">
        {/* The tools scroll on a short window; AI stays pinned at the foot. */}
        <div className="flex min-h-0 w-full flex-1 flex-col items-center gap-px overflow-y-auto py-1 [scrollbar-width:none]">
        {rail.map((entry, i) =>
          entry.kind === 'cap' ? (
            <span key={`cap-${entry.label}`} className="mt-1.5 text-[11px] font-medium tracking-[0.08em] text-muted-foreground">
              {entry.label}
            </span>
          ) : entry.kind === 'tool' ? (
            <RailTool key={`tool-${entry.item.label}-${i}`} item={entry.item} />
          ) : (
            <FlyoutGroup key={entry.group.id} group={entry.group} label={entry.label} openId={openId} onToggle={handleToggle} />
          ),
        )}
        </div>
        {/* The agent surface sits at the foot of the rail, separated: it
            configures who Roshera talks to rather than acting on geometry. */}
        <div className="mt-auto pt-2 w-full flex justify-center border-t border-border/60">
          <AgentButton />
        </div>
      </div>
    </>
  )
}
