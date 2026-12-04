import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { AttachmentRefusal, prepareAttachment } from '@/lib/attachment-prepare'
import { attachmentName, type PreparedAttachment } from '@/lib/prompt-attachments'

/** One file on the composer, from the moment it is attached. */
export interface ComposerAttachment {
  id: string
  /** The name it goes by in this message (unique; see `attachmentName`). */
  name: string
  status: 'preparing' | 'ready' | 'refused'
  /** While a PDF renders: the page being rendered. */
  progress: { page: number; pages: number } | null
  prepared: PreparedAttachment | null
  /** Why it cannot be sent, naming it. */
  refusal: string | null
}

export interface ComposerAttachments {
  items: readonly ComposerAttachment[]
  /** Attach files (picker, drop, paste), in the order given. */
  add: (files: readonly File[]) => void
  /** Remove one chip; a PDF still rendering stops after its current page. */
  remove: (id: string) => void
  /** Forget every attachment (after a send). */
  reset: () => void
  /** Something is still being read or rendered. */
  preparing: boolean
  /** What the next message carries, in order. */
  ready: readonly PreparedAttachment[]
  /** The first attachment that cannot be sent, if any. */
  refused: ComposerAttachment | null
}

let nextId = 0

/**
 * The composer's attachments (lib/prompt-attachments.ts): each file read --
 * and a PDF rendered -- as soon as it is attached, shown as a chip that says
 * what it is doing, removable at any time. A file that cannot be sent stays
 * as a refused chip with its reason until the person removes it: it is never
 * dropped silently.
 */
export function useComposerAttachments(): ComposerAttachments {
  const [items, setItems] = useState<ComposerAttachment[]>([])
  // Ids still on the composer, read by a PDF render between pages so a
  // removed chip stops rendering.
  const live = useRef(new Set<string>())
  // Names in use, kept in step with `items` (and ahead of it within one
  // `add` call) so two files of the same name never share a label.
  const names = useRef(new Map<string, string>())

  const update = useCallback((id: string, patch: Partial<ComposerAttachment>) => {
    setItems((xs) => xs.map((x) => (x.id === id ? { ...x, ...patch } : x)))
  }, [])

  const add = useCallback(
    (files: readonly File[]) => {
      const fresh: ComposerAttachment[] = []
      for (const file of files) {
        const id = `att-${++nextId}`
        const name = attachmentName(file.name, new Set(names.current.values()))
        names.current.set(id, name)
        live.current.add(id)
        fresh.push({ id, name, status: 'preparing', progress: null, prepared: null, refusal: null })
        void prepareAttachment(
          file,
          name,
          (progress) => {
            if (live.current.has(id)) update(id, { progress })
          },
          () => !live.current.has(id),
        ).then(
          (prepared) => {
            if (live.current.has(id)) update(id, { status: 'ready', progress: null, prepared })
          },
          (err: unknown) => {
            if (!live.current.has(id)) return
            const refusal =
              err instanceof AttachmentRefusal
                ? err.message
                : `${name} could not be prepared (${err instanceof Error ? err.message : String(err)}).`
            update(id, { status: 'refused', progress: null, refusal })
          },
        )
      }
      if (fresh.length > 0) setItems((xs) => [...xs, ...fresh])
    },
    [update],
  )

  const remove = useCallback((id: string) => {
    live.current.delete(id)
    names.current.delete(id)
    setItems((xs) => xs.filter((x) => x.id !== id))
  }, [])

  const reset = useCallback(() => {
    live.current.clear()
    names.current.clear()
    setItems([])
  }, [])

  // Nothing renders on for a composer that is gone.
  useEffect(() => {
    const ids = live.current
    return () => ids.clear()
  }, [])

  const ready = useMemo(
    () => items.flatMap((x) => (x.status === 'ready' && x.prepared ? [x.prepared] : [])),
    [items],
  )
  const preparing = items.some((x) => x.status === 'preparing')
  const refused = items.find((x) => x.status === 'refused') ?? null

  return { items, add, remove, reset, preparing, ready, refused }
}
