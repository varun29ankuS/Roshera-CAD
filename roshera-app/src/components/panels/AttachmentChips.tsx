import { useCallback, useSyncExternalStore } from 'react'
import { cn } from '@/lib/utils'
import { AlertTriangle, FileText, Loader2, X } from '@/components/ui/icons'
import { recordDetail, type AttachmentRecord } from '@/lib/prompt-attachments'
import { subscribeThumbs, thumbsFor } from '@/lib/attachment-thumbs'
import type { ComposerAttachment } from '@/hooks/use-composer-attachments'

/**
 * Images and drawings attached to a message (lib/prompt-attachments.ts), as
 * chips: on the composer, what the next message will give the agent, each
 * removable, saying so while a PDF renders and why when one is refused; on a
 * sent line, what that message gave it -- a small picture, the name, the
 * page count. The selection chips' grammar (SelectionChips.tsx): transparent
 * washes, no blur, 11 px.
 */

const CHIP =
  'inline-flex max-w-full min-w-0 items-center gap-1.5 rounded border px-1.5 py-[3px] text-[11px] leading-none'

function Thumb({ src, className }: { src: string | null; className: string }) {
  return src ? (
    <img src={src} alt="" aria-hidden draggable={false} className={cn('shrink-0 rounded-sm border border-border/60 bg-white object-contain', className)} />
  ) : (
    <span className={cn('flex shrink-0 items-center justify-center rounded-sm border border-border/60', className)}>
      <FileText size={10} className="text-muted-foreground" aria-hidden />
    </span>
  )
}

function composerDetail(a: ComposerAttachment): string {
  if (a.status === 'refused') return 'refused'
  if (a.status === 'preparing') {
    return a.progress ? `rendering page ${a.progress.page} of ${a.progress.pages}…` : 'reading…'
  }
  const p = a.prepared
  if (!p) return ''
  return p.kind === 'pdf' ? `PDF · ${p.pages} page${p.pages === 1 ? '' : 's'} · ${p.images.length} images` : 'image'
}

/** On the composer: one chip per attached file, in order. */
export function ComposerAttachmentChips({
  items,
  onRemove,
}: {
  items: readonly ComposerAttachment[]
  onRemove: (id: string) => void
}) {
  if (items.length === 0) return null
  return (
    <div role="list" aria-label="Files attached to this message" className="flex flex-wrap items-center gap-1 px-2 pt-1.5">
      {items.map((a) => {
        const refused = a.status === 'refused'
        const detail = composerDetail(a)
        return (
          <span
            key={a.id}
            role="listitem"
            title={refused ? (a.refusal ?? a.name) : `Attached: ${a.name} · ${detail}`}
            className={cn(
              CHIP,
              refused
                ? 'border-red-500/40 bg-red-500/[0.06]'
                : a.status === 'preparing'
                  ? 'border-dashed border-primary/30'
                  : 'border-primary/30 bg-primary/[0.06]',
            )}
          >
            {refused ? (
              <AlertTriangle size={11} className="shrink-0" aria-hidden />
            ) : a.status === 'preparing' ? (
              <Loader2 size={11} className="shrink-0 animate-spin" aria-hidden />
            ) : (
              <Thumb src={a.prepared?.thumb ?? null} className="h-4 w-4" />
            )}
            <span className="max-w-[12rem] truncate text-foreground">{a.name}</span>
            <span
              className={cn(
                'shrink-0',
                refused ? 'text-red-600 dark:text-red-400' : 'font-mono text-muted-foreground',
              )}
            >
              {detail}
            </span>
            <button
              type="button"
              onClick={() => onRemove(a.id)}
              aria-label={`Remove ${a.name}`}
              title="Remove from this message"
              className="cad-focus -mr-0.5 shrink-0 rounded text-muted-foreground hover:text-foreground"
            >
              <X size={10} />
            </button>
          </span>
        )
      })}
    </div>
  )
}

/** The thumbnails a sent line shows, live: they arrive the moment the line
 *  is written, and come back from this browser's storage after a reload. */
function useLineThumbs(lineId: string): readonly (string | null)[] {
  const get = useCallback(() => thumbsFor(lineId), [lineId])
  return useSyncExternalStore(subscribeThumbs, get)
}

/** On a sent line: what the agent was given, read back from the line. */
export function LineAttachmentChips({ lineId, records }: { lineId: string; records: readonly AttachmentRecord[] }) {
  const thumbs = useLineThumbs(lineId)
  return (
    <span role="list" aria-label="Files sent with this message" className="mt-1 flex flex-wrap gap-1 font-normal">
      {records.map((r, i) => (
        <span
          key={`${r.name}|${i}`}
          role="listitem"
          title={`${r.name} · ${recordDetail(r)} · the agent was given ${r.images} image${r.images === 1 ? '' : 's'}`}
          className={cn(CHIP, 'border-primary/25 bg-transparent py-1')}
        >
          <Thumb src={thumbs[i] ?? null} className="h-8 w-8" />
          <span className="flex min-w-0 flex-col gap-0.5">
            <span className="max-w-[12rem] truncate text-foreground">{r.name}</span>
            <span className="font-mono text-muted-foreground">{recordDetail(r)}</span>
          </span>
        </span>
      ))}
    </span>
  )
}
