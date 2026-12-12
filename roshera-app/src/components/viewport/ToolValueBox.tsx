/**
 * The value box on the model (step 1 of the parity build order, 2026-12-12;
 * SolidCraft 0.62, study steps 12 and 16): the open tool's main value, at
 * the geometry it changes -- the tip of the extrude arrow. It takes the
 * keyboard as soon as the tool has what it needs, its text selected, so
 * typing "20" replaces the value, the preview follows, Enter applies and Esc
 * cancels. It edits the same field text as the panel and the arrow.
 *
 * While it has the focus, letters and digits are typed, never shortcuts: the
 * key dispatcher leaves a focused field alone (`lib/typing-target`).
 */

import { useCallback } from 'react'
import { Html } from '@react-three/drei'
import { readField, readValues, unitOf } from '@/lib/tools/fields'
import { closeTool, commitTool, fieldsOf, setToolText, TOOLS } from '@/lib/tools/tools'
import { useToolStore } from '@/stores/tool-store'
import { useExtrudeStore } from '@/stores/extrude-store'
import { useSceneStore } from '@/stores/scene-store'
import { cn } from '@/lib/utils'

export function ToolValueBox() {
  const id = useToolStore((s) => s.id)
  const texts = useToolStore((s) => s.texts)
  // The anchor moves with the picked face.
  const target = useExtrudeStore((s) => s.target)
  // ...and with the picked edges (a fillet's radius sits on its first edge).
  const firstEdge = useSceneStore((s) => s.subElementSelections.find((e) => e.type === 'edge')?.index ?? null)
  const def = id ? TOOLS[id] : null
  const field = def?.main ? fieldsOf(def, texts).find((f) => f.key === def.main) : undefined
  const ready = def !== null && def.needs() === null
  const read = def ? readValues(fieldsOf(def, texts), texts) : null
  // While the text is not a value the box stays where the last value put it.
  const at = def?.anchor ? def.anchor(read && 'values' in read ? read.values : {}) : null
  const shown = ready && field !== undefined && at !== null

  // Take the keyboard when the box appears -- the tool now has its face --
  // and again for another face. A callback ref, because drei mounts the
  // box's content after this component's effects have run.
  const faceKey = `${id}:${target?.objectId}:${target?.faceId}:${firstEdge}`
  const ref = useCallback(
    (box: HTMLInputElement | null) => {
      if (!box) return
      box.focus()
      box.select()
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- a new face or tool is a new box to focus
    [faceKey],
  )

  if (!shown || !field || !at) return null
  const text = texts[field.key] ?? ''
  const bad = readField(field, text).reason !== undefined
  return (
    // Beside its point, not on it: the box never hides the edge or face tip
    // it is about.
    <Html position={at} zIndexRange={[40, 30]} style={{ pointerEvents: 'auto', transform: 'translate(14px, -50%)' }}>
      <label className="flex items-center gap-1.5 whitespace-nowrap rounded-md border border-border bg-card/95 px-2 py-1 text-[12px] shadow-md">
        <span className="text-muted-foreground">{field.label}</span>
        <input
          ref={ref}
          name="tool-value-box"
          aria-label={`${def!.title} ${field.label.toLowerCase()}`}
          value={text}
          inputMode="decimal"
          aria-invalid={bad || undefined}
          onChange={(e) => setToolText(field.key, e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault()
              e.stopPropagation()
              void commitTool()
            } else if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              closeTool()
            }
          }}
          className={cn('cad-focus h-6 w-16 rounded border bg-background px-1.5 font-mono', bad ? 'border-red-500/60' : 'border-border/70')}
        />
        <span className="text-muted-foreground">{unitOf(field.kind)}</span>
      </label>
    </Html>
  )
}
