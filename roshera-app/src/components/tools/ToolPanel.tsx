/**
 * The tool panel, built once (step 1 of the parity build order, 2026-12-12):
 * every modelling tool's panel is generated from its definition
 * (`lib/tools/tools.ts`) -- its fields, what it needs picked, its preview
 * state, why OK is off, and the kernel's reason when it refuses.
 *
 * Keys, as studied in SolidCraft 0.62: Enter is OK, Esc cancels. When the
 * tool has a box on the model, that box takes the keyboard; otherwise the
 * panel's main field does, its text selected, so typing replaces it.
 */

import { useEffect, useRef } from 'react'
import { X } from '@/components/ui/icons'
import { readField, unitOf, type FieldDef } from '@/lib/tools/fields'
import { closeTool, commitBlocker, commitTool, fieldsOf, schedulePreview, setToolText, TOOLS } from '@/lib/tools/tools'
import { useToolStore } from '@/stores/tool-store'
import { useExtrudeStore } from '@/stores/extrude-store'
import { useSceneStore } from '@/stores/scene-store'
import { CommandIcon } from '@/components/commands/command-ui'
import { cn } from '@/lib/utils'

function Field({ f, text, focus, onChoose }: { f: FieldDef; text: string; focus: boolean; onChoose?: () => void }) {
  const ref = useRef<HTMLInputElement>(null)
  useEffect(() => {
    if (focus) {
      ref.current?.focus()
      ref.current?.select()
    }
  }, [focus])
  if (f.kind === 'choice') {
    return (
      <div className="flex items-center gap-2">
        <span className="w-16 shrink-0 text-muted-foreground">{f.label}</span>
        <div role="radiogroup" aria-label={f.label} className="grid flex-1 auto-cols-fr grid-flow-col gap-1 rounded-md bg-muted/70 p-0.5">
          {f.options.map(([value, label]) => (
            <button
              key={value}
              type="button"
              role="radio"
              aria-checked={text === value}
              onClick={() => {
                setToolText(f.key, value)
                onChoose?.()
              }}
              className={cn('cad-focus rounded px-2 py-1', text === value ? 'bg-background font-semibold shadow-sm' : 'text-muted-foreground')}
            >
              {label}
            </button>
          ))}
        </div>
      </div>
    )
  }
  const bad = readField(f, text).reason !== undefined
  return (
    <label className="flex items-center gap-2">
      <span className="w-16 shrink-0 text-muted-foreground">{f.label}</span>
      <input
        ref={ref}
        name={`tool-field-${f.key}`}
        value={text}
        inputMode="decimal"
        aria-invalid={bad || undefined}
        onChange={(e) => setToolText(f.key, e.target.value)}
        className={cn('cad-focus h-7 w-20 rounded border bg-background/70 px-2 font-mono', bad ? 'border-red-500/60' : 'border-border/70')}
      />
      <span className="text-muted-foreground">{unitOf(f.kind)}</span>
    </label>
  )
}

export function ToolPanel() {
  const id = useToolStore((s) => s.id)
  const texts = useToolStore((s) => s.texts)
  const status = useToolStore((s) => s.status)
  const error = useToolStore((s) => s.error)
  // What the tool needs picked is re-read when the picks change -- and the
  // preview follows them (another edge, another face, another part).
  const target = useExtrudeStore((s) => s.target)
  const selected = useSceneStore((s) => s.selectedIds)
  const picks = useSceneStore((s) => s.subElementSelections)
  useEffect(() => {
    if (!id) return
    // A tool that starts by itself on a pick (New sketch: a flat face) does.
    if (TOOLS[id].autoCommit?.()) {
      void commitTool()
      return
    }
    schedulePreview()
  }, [id, target, selected, picks])
  if (!id) return null
  const def = TOOLS[id]
  const blocker = commitBlocker()
  const needs = def.needs()
  const fields = fieldsOf(def, texts)
  const summary = def.summary?.() ?? null
  const rows = def.rows ? def.rows.count(texts) : 0
  // The box on the model takes the keyboard when the tool has one.
  const boxOnModel = def.main !== undefined && def.anchor !== undefined && needs === null
  // A tool that runs on a choice (New sketch) has no preview to speak of.
  const line = def.startsOnChoice
    ? needs
    : needs ??
    (status === 'previewing'
      ? 'Previewing…'
      : status === 'no-shape'
        ? 'The kernel has no shape for these values.'
        : status === 'committing'
          ? 'Applying…'
          : blocker ?? (def.preview ? 'The ghost shows the result. Enter applies it.' : 'No preview for this tool yet. Enter applies it.'))
  return (
    <section
      key={id}
      aria-label={def.title}
      // A tool's panel rises in when it opens (index.css cad-enter).
      className="cad-enter pointer-events-auto w-64 shrink-0 overflow-hidden rounded-lg border border-border bg-card/95 text-xs shadow-md"
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.stopPropagation()
          closeTool()
        } else if (e.key === 'Enter') {
          e.preventDefault()
          e.stopPropagation()
          void commitTool()
        }
      }}
    >
      <div className="flex items-center gap-2 border-b border-border/70 px-3 py-2">
        <CommandIcon id={def.command} size={18} />
        <span className="flex-1 text-[13px] font-semibold">{def.title}</span>
        <button type="button" aria-label="Cancel" onClick={closeTool} className="cad-focus rounded p-0.5 text-muted-foreground hover:text-foreground">
          <X size={14} />
        </button>
      </div>
      <div className="flex flex-col gap-2.5 px-3 py-2.5">
        {summary && <p className="text-[11px] font-medium text-foreground/80">{summary}</p>}
        {fields.map((f) => (
          <Field
            key={f.key}
            f={f}
            text={texts[f.key] ?? String(f.initial)}
            focus={!boxOnModel && f.key === def.main}
            // Choosing runs it at once (New sketch: the plane).
            onChoose={def.startsOnChoice ? () => void commitTool() : undefined}
          />
        ))}
        {def.rows && (
          <div className="flex gap-1.5">
            <button
              type="button"
              aria-disabled={rows >= def.rows.max || undefined}
              onClick={() => rows < def.rows!.max && setToolText(def.rows!.key, String(rows + 1))}
              className={cn('cad-focus rounded border border-border px-2 py-0.5', rows >= def.rows.max && 'opacity-50')}
            >
              Add a {def.rows.label}
            </button>
            <button
              type="button"
              aria-disabled={rows <= def.rows.min || undefined}
              onClick={() => rows > def.rows!.min && setToolText(def.rows!.key, String(rows - 1))}
              className={cn('cad-focus rounded border border-border px-2 py-0.5', rows <= def.rows.min && 'opacity-50')}
            >
              Remove the last
            </button>
          </div>
        )}
        <p className="min-h-4 text-[11px] text-muted-foreground" role="status">
          {line}
        </p>
        {error && <p className="text-[11px] text-red-700 dark:text-red-300">{error}</p>}
        <div className="flex justify-end gap-1.5">
          <button type="button" onClick={closeTool} className="cad-focus rounded border border-border px-3 py-1">
            Cancel
          </button>
          <button
            type="button"
            aria-disabled={blocker !== null || undefined}
            title={blocker ?? undefined}
            onClick={() => void commitTool()}
            className={cn('cad-focus rounded bg-[#2F6FDB] px-4 py-1 font-semibold text-white', blocker !== null && 'opacity-50')}
          >
            {status === 'committing' ? 'Applying…' : 'OK'}
          </button>
        </div>
      </div>
    </section>
  )
}
