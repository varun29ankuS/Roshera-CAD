import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from 'react'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { ArrowLeft, ArrowRight, X } from '@/components/ui/icons'
import { cn } from '@/lib/utils'
import {
  base64DecodedBytes,
  formatBytes,
  sentImageUrl,
  type AttachmentRecord,
  type GoneView,
  type SentAttachment,
} from '@/lib/prompt-attachments'
import { sentAttachmentStore, type SentLookup } from '@/lib/sent-attachments'

/**
 * WHAT THE AGENT WAS SENT, IMAGE BY IMAGE
 * =======================================
 * Opened from an attachment chip (AttachmentChips.tsx): on the composer, what
 * the next message will give the agent; on a sent line, what that message
 * gave it. It shows the attachment's opening text block, then each image the
 * agent got, in send order, with the label block it read just before that
 * image (verbatim, in the board's mono font), the image's pixel size and its
 * byte size -- the very base64 that was sent, shown as it is, never
 * re-rendered.
 *
 * Previous / next by the buttons, the list or the arrow keys; a click (or
 * Enter) toggles fit-to-window and 1:1 (one image pixel per screen pixel);
 * at 1:1 drag to pan. Esc or the close button closes it. The dialog
 * primitive keeps focus inside and hands it back to the chip; every key
 * pressed inside stops here, so the scene's own shortcuts (Delete deletes
 * the selected parts, Esc clears the selection) never act behind it.
 *
 * A sent line's images come from this browser's store (lib/sent-attachments);
 * where they are gone the viewer says so and lists the labels from the line's
 * record -- never a blank or broken image.
 */

/** What to show. `opening` is new on every click of a chip, so each opening
 *  starts afresh at the first image. */
export type ViewerSource =
  | { kind: 'composer'; attachment: SentAttachment; index: number; total: number; opening: number }
  | { kind: 'line'; lineId: string; index: number; total: number; record: AttachmentRecord; opening: number }

export function AttachmentViewer({
  source,
  onClose,
  returnFocus,
}: {
  source: ViewerSource | null
  onClose: () => void
  /** The chip that opened it: focus goes back there on close. */
  returnFocus: RefObject<HTMLElement | null>
}) {
  // Keep the last source while the dialog animates shut, so its content
  // does not vanish a frame before its frame does.
  const [shown, setShown] = useState<ViewerSource | null>(source)
  if (source && source !== shown) setShown(source)

  return (
    <Dialog
      open={source !== null}
      onOpenChange={(open) => {
        if (!open) onClose()
      }}
    >
      {shown && (
        <ViewerBody key={sourceKey(shown)} source={shown} onClose={onClose} returnFocus={returnFocus} />
      )}
    </Dialog>
  )
}

function sourceKey(s: ViewerSource): string {
  return s.kind === 'line' ? `line|${s.lineId}|${s.index}|${s.opening}` : `composer|${s.opening}`
}

type Resolved = { state: 'loading' } | SentLookup

/** The attachment to show: the composer's at once; a sent line's from the
 *  store, which may take a moment after a reload. */
function useResolved(source: ViewerSource): Resolved {
  const [found, setFound] = useState<SentLookup | null>(null)
  useEffect(() => {
    if (source.kind !== 'line') return
    let live = true
    void sentAttachmentStore.lookup(source.lineId, source.index, source.record).then((r) => {
      if (live) setFound(r)
    })
    return () => {
      live = false
    }
  }, [source])
  if (source.kind === 'composer') return { state: 'stored', attachment: source.attachment }
  return found ?? { state: 'loading' }
}

function ViewerBody({
  source,
  onClose,
  returnFocus,
}: {
  source: ViewerSource
  onClose: () => void
  returnFocus: RefObject<HTMLElement | null>
}) {
  const resolved = useResolved(source)
  const closeRef = useRef<HTMLButtonElement>(null)
  const [at, setAt] = useState(0)
  const count = resolved.state === 'stored' ? resolved.attachment.images.length : 0

  const go = useCallback(
    (step: number) => {
      if (count === 0) return
      setAt((i) => Math.min(count - 1, Math.max(0, i + step)))
    },
    [count],
  )

  const name = source.kind === 'line' ? source.record.name : source.attachment.name
  const sentWords = source.kind === 'line' ? 'What the agent was sent' : 'What the agent will be sent'

  return (
    <DialogContent
      showCloseButton={false}
      initialFocus={closeRef}
      finalFocus={returnFocus}
      className="flex h-[min(92vh,60rem)] w-[min(96vw,80rem)] max-w-none flex-col gap-0 overflow-hidden p-0 text-[11px] sm:max-w-none"
      onKeyDown={(e) => {
        // Tab stays with the dialog's focus trap; every other key ends here
        // so the scene's shortcuts never act behind the viewer.
        if (e.key === 'Tab') return
        e.stopPropagation()
        if (e.key === 'Escape') {
          e.preventDefault()
          onClose()
        } else if (e.key === 'ArrowLeft') {
          e.preventDefault()
          go(-1)
        } else if (e.key === 'ArrowRight') {
          e.preventDefault()
          go(1)
        }
      }}
    >
      <header className="flex shrink-0 items-start gap-3 border-b border-border px-3 py-2">
        <div className="min-w-0 flex-1">
          <DialogTitle className="truncate text-sm leading-snug">{name}</DialogTitle>
          <DialogDescription className="text-[11px] text-muted-foreground">
            {sentWords} · attachment {source.index + 1} of {source.total}
            {resolved.state === 'stored' &&
              ` · ${resolved.attachment.images.length} image${resolved.attachment.images.length === 1 ? '' : 's'}`}
            {source.kind === 'composer' && ' · as it stands if you send now'}
          </DialogDescription>
        </div>
        <button
          ref={closeRef}
          type="button"
          onClick={onClose}
          aria-label="Close"
          title="Close (Esc)"
          className="cad-focus flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <X size={12} />
        </button>
      </header>

      {resolved.state === 'loading' ? (
        <p role="status" className="px-3 py-4 text-muted-foreground">
          Reading the images kept in this browser…
        </p>
      ) : resolved.state === 'gone' ? (
        <GoneBody gone={resolved.gone} />
      ) : (
        <StoredBody attachment={resolved.attachment} at={Math.min(at, Math.max(0, count - 1))} setAt={setAt} go={go} />
      )}
    </DialogContent>
  )
}

function GoneBody({ gone }: { gone: GoneView }) {
  return (
    <div className="min-h-0 flex-1 overflow-auto px-3 py-3">
      <p role="status" className="max-w-[72ch] text-xs leading-relaxed text-foreground">
        {gone.message}
      </p>
      {gone.labels && (
        <ol className="mt-2 space-y-0.5 font-mono text-[11px] text-muted-foreground">
          {gone.labels.map((label, i) => (
            <li key={i} className="flex gap-2">
              <span className="w-6 shrink-0 text-right tabular-nums">{i + 1}</span>
              <span className="min-w-0 break-words">{label}</span>
            </li>
          ))}
        </ol>
      )}
    </div>
  )
}

function mimeName(mime: string): string {
  return mime.slice(mime.indexOf('/') + 1).toUpperCase()
}

interface Natural {
  width: number
  height: number
}

function StoredBody({
  attachment,
  at,
  setAt,
  go,
}: {
  attachment: SentAttachment
  at: number
  setAt: (i: number) => void
  go: (step: number) => void
}) {
  const images = attachment.images
  const image = images[at]
  const [actual, setActual] = useState(false)
  // Read from the decoded image itself: the sent bytes' own size.
  const [natural, setNatural] = useState<Record<number, Natural>>({})
  const [failed, setFailed] = useState<Record<number, boolean>>({})
  const stageRef = useRef<HTMLDivElement>(null)
  const listRef = useRef<HTMLOListElement>(null)
  const suppressClick = useRef(false)
  // Where to centre the view when switching to 1:1 (fractions of the image).
  const centre = useRef<{ fx: number; fy: number } | null>(null)

  // A new image starts at its top-left corner.
  useLayoutEffect(() => {
    const stage = stageRef.current
    if (stage) {
      stage.scrollLeft = 0
      stage.scrollTop = 0
    }
    listRef.current?.querySelector('[aria-current="true"]')?.scrollIntoView({ block: 'nearest' })
  }, [at])

  // Entering 1:1: bring the point that was clicked to the middle.
  useLayoutEffect(() => {
    const stage = stageRef.current
    const c = centre.current
    centre.current = null
    if (!actual || !stage || !c) return
    stage.scrollLeft = c.fx * stage.scrollWidth - stage.clientWidth / 2
    stage.scrollTop = c.fy * stage.scrollHeight - stage.clientHeight / 2
  }, [actual])

  const toggle = useCallback(
    (e: ReactMouseEvent<HTMLButtonElement>) => {
      if (suppressClick.current) {
        suppressClick.current = false
        return
      }
      if (!actual) {
        const img = e.currentTarget.querySelector('img')
        const r = img?.getBoundingClientRect()
        // A keyboard press (detail 0) or a click off the picture centres it.
        centre.current =
          r && e.detail > 0 && r.width > 0 && r.height > 0
            ? {
                fx: Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)),
                fy: Math.min(1, Math.max(0, (e.clientY - r.top) / r.height)),
              }
            : { fx: 0.5, fy: 0.5 }
      }
      setActual((a) => !a)
    },
    [actual],
  )

  // Drag to pan at 1:1. Window listeners, not pointer capture, so the
  // button still gets its click; a drag past a few pixels is a pan, and the
  // click it ends with does not toggle.
  const startPan = useCallback(
    (e: ReactPointerEvent<HTMLButtonElement>) => {
      const stage = stageRef.current
      if (!actual || !stage || e.button !== 0) return
      e.preventDefault()
      const start = { x: e.clientX, y: e.clientY, left: stage.scrollLeft, top: stage.scrollTop }
      let moved = false
      const move = (ev: PointerEvent) => {
        const dx = ev.clientX - start.x
        const dy = ev.clientY - start.y
        if (Math.abs(dx) + Math.abs(dy) > 3) moved = true
        stage.scrollLeft = start.left - dx
        stage.scrollTop = start.top - dy
      }
      const up = () => {
        window.removeEventListener('pointermove', move)
        window.removeEventListener('pointerup', up)
        window.removeEventListener('pointercancel', up)
        suppressClick.current = moved
        // The click that ends a drag fires in this same task. A drag let go
        // off the image sends no click to it, so the flag must not outlive
        // this task or it would swallow the next real click (or Enter).
        setTimeout(() => {
          suppressClick.current = false
        }, 0)
      }
      window.addEventListener('pointermove', move)
      window.addEventListener('pointerup', up)
      window.addEventListener('pointercancel', up)
    },
    [actual],
  )

  if (!image) {
    return (
      <div className="min-h-0 flex-1 overflow-auto px-3 py-3">
        <Intro text={attachment.intro} />
        <p className="mt-2 text-muted-foreground">This attachment carried no images.</p>
      </div>
    )
  }

  const size = natural[at]
  const dpr = typeof window === 'undefined' ? 1 : window.devicePixelRatio || 1
  const bytes = base64DecodedBytes(image.data)

  return (
    <>
      <div className="shrink-0 border-b border-border px-3 py-2">
        <Intro text={attachment.intro} />
      </div>
      <div className="flex min-h-0 flex-1">
        <nav aria-label="Images in send order" className="hidden w-64 shrink-0 overflow-auto border-r border-border sm:block">
          <ol ref={listRef} className="py-1">
            {images.map((img, i) => (
              <li key={i}>
                <button
                  type="button"
                  onClick={() => setAt(i)}
                  aria-current={i === at ? 'true' : undefined}
                  className={cn(
                    'cad-focus flex w-full gap-2 px-2 py-1 text-left font-mono text-[11px] leading-snug',
                    i === at ? 'bg-primary/[0.10] text-foreground' : 'text-muted-foreground hover:bg-muted hover:text-foreground',
                  )}
                >
                  <span className="w-5 shrink-0 text-right tabular-nums">{i + 1}</span>
                  <span className="min-w-0 break-words">{img.label}</span>
                </button>
              </li>
            ))}
          </ol>
        </nav>

        <div className="flex min-w-0 flex-1 flex-col">
          <div
            ref={stageRef}
            className={cn('relative min-h-0 flex-1 bg-muted/40', actual ? 'overflow-auto' : 'overflow-hidden')}
          >
            {failed[at] ? (
              <p role="status" className="p-4 text-xs text-foreground">
                This browser could not decode the image as it was sent ({mimeName(image.mimeType)}, {formatBytes(bytes)}).
              </p>
            ) : (
              <div
                className={cn(
                  'flex items-center justify-center p-3',
                  actual ? 'h-max min-h-full w-max min-w-full' : 'h-full w-full',
                )}
              >
                <button
                  type="button"
                  onClick={toggle}
                  onPointerDown={startPan}
                  aria-label={actual ? 'Fit the image to the window' : 'Show the image at 1:1, one image pixel per screen pixel'}
                  title={actual ? 'Click: fit to window · drag: pan' : 'Click: 1:1'}
                  className={cn(
                    'cad-focus flex items-center justify-center rounded-sm',
                    actual ? 'cursor-grab active:cursor-grabbing' : 'h-full w-full cursor-zoom-in',
                  )}
                >
                  <img
                    key={at}
                    src={sentImageUrl(image)}
                    alt={image.label}
                    draggable={false}
                    onLoad={(e) => {
                      const { naturalWidth: width, naturalHeight: height } = e.currentTarget
                      setNatural((n) => ({ ...n, [at]: { width, height } }))
                    }}
                    onError={() => setFailed((f) => ({ ...f, [at]: true }))}
                    style={actual && size ? { width: size.width / dpr, height: size.height / dpr } : undefined}
                    className={cn(
                      'block select-none border border-border/60',
                      actual ? 'max-w-none' : 'max-h-full max-w-full object-contain',
                    )}
                  />
                </button>
              </div>
            )}
          </div>

          <footer className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-t border-border px-3 py-2">
            <p className="min-w-0 flex-1 basis-full font-mono text-[11px] text-foreground sm:basis-auto">
              {image.label}
            </p>
            <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
              {size ? `${size.width} × ${size.height} px` : '… px'} · {mimeName(image.mimeType)} · {formatBytes(bytes)}
              {' '}({formatBytes(image.data.length)} as base64)
            </span>
            <span className="text-[11px] text-muted-foreground">{actual ? '1:1' : 'fit'}</span>
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => go(-1)}
                // aria-disabled, not disabled: a focused button that turns
                // disabled drops focus out of the dialog.
                aria-disabled={at === 0}
                aria-label="Previous image"
                title="Previous image (←)"
                className="cad-focus flex h-6 w-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground aria-disabled:opacity-40"
              >
                <ArrowLeft size={12} />
              </button>
              <span className="min-w-[4.5rem] text-center text-[11px] tabular-nums text-muted-foreground" aria-live="polite">
                {at + 1} of {images.length}
              </span>
              <button
                type="button"
                onClick={() => go(1)}
                aria-disabled={at === images.length - 1}
                aria-label="Next image"
                title="Next image (→)"
                className="cad-focus flex h-6 w-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground aria-disabled:opacity-40"
              >
                <ArrowRight size={12} />
              </button>
            </div>
          </footer>
        </div>
      </div>
    </>
  )
}

function Intro({ text }: { text: string }) {
  return (
    <section aria-label="The attachment's opening text block">
      <p className="text-[11px] text-muted-foreground">Opening text block</p>
      <p className="mt-0.5 max-w-[100ch] whitespace-pre-wrap font-mono text-[11px] leading-snug text-foreground">{text}</p>
    </section>
  )
}
