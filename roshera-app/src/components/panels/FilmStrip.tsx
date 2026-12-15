/**
 * The history track, built the way video editors build a timeline (Premiere,
 * Resolve, Final Cut -- Varun 2026-11-13): one row of clips, a clip per
 * feature (a real picture of the part right after it, rendered by the
 * kernel from its frame cache, with the tool icon and the name), and an
 * orange TRAY round the clips from the first to the current one, its right
 * edge a handle (iOS Photos' trim frame). Drag the playhead or click a clip to travel; the
 * viewport is the viewer -- it shows that step as the playhead moves (no
 * pop-up preview). Clips after the playhead fade back, as below a rollback
 * bar. Transport: start, back, play / pause, forward, end (live). Right-click
 * a clip for the actions on the step that defines it.
 *
 * Motion (iOS-grade): the tray glides on an ease-out spring curve when it
 * jumps and follows the pointer exactly while dragging; the current clip
 * lifts; the track scrolls smoothly to keep the playhead in view. All motion
 * stops for users who ask the system for reduced motion.
 */
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { cn } from '@/lib/utils'
import { chapterIconKey, chapterTitle, framePictureUrl, type Chapter } from '@/lib/chapters-api'
import { Box, Pause, Play, ToolIcons, X } from '@/components/ui/icons'
import { frameIndexAt, stepTo } from '@/lib/history-view'
import { nextPlayIndex } from '@/lib/slider'
import { prefetchStep, useHistoryView } from '@/stores/history-view-store'
import { DocumentScopedCache, scopeToken } from '@/lib/document-scope'
import { shareInFlight } from '@/lib/in-flight'
import { createLimiter } from '@/lib/request-limiter'
import { useDocumentStore } from '@/stores/document-store'
import { useFinishedSketches } from '@/hooks/use-finished-sketches'
import { sketchThumb, sketchWords } from '@/lib/finished-sketches'
import type { FinishedSketch } from '@/lib/csketch-api'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { alertDialog } from '@/lib/app-dialog'

// Compact clips (Varun 2026-11-13): the viewport is the viewer; the track is
// an index.
const FRAME_PX = 44
/** A clip's width: room for a step's whole name ("Extrude 12") on up to two
 *  lines -- at 52 px every name past eight letters read "Sketch…" (sketch
 *  audit 2026-12-14). */
const CLIP_PX = 64
/** A clip's width plus the gap after it: the pitch a drag steps by. */
const FRAME_PITCH = CLIP_PX + 8
const STRIP_PAD_LEFT = 12
/** iOS's sheet / spring-like ease-out: fast start, long soft settle. */
const GLIDE = 'cubic-bezier(0.32, 0.72, 0, 1)'
const GLIDE_MS = 380
const PLAY_STEP_MS = 850

/** Pictures already fetched, by branch, step and pixel size: a picture seen
 *  once shows instantly after. Bounded; an evicted picture's object URL is
 *  released. Scoped to the open document (`lib/document-scope.ts`): every
 *  document numbers its history from step 0, and keyed by step alone the
 *  strip showed the previous document's pictures after a tab switch. */
const MAX_PICTURES = 300
const pictures = new DocumentScopedCache<string>(MAX_PICTURES, (url) => URL.revokeObjectURL(url))
/** Picture requests in flight, per document generation and picture: a
 *  re-run effect (or a second strip) shares the request instead of asking
 *  again -- each step picture was fetched twice on every switch. */
const pictureLoads = new Map<string, Promise<string | null>>()
/** A few pictures at a time: the strip of a 569-step document asked for 337
 *  at once and emptied the read budget (429s for the history and the
 *  notebook after them, 2026-12-12). */
const pictureSlots = createLimiter(6)

/** True once `ref`'s element has come within reach of the screen (and from
 *  then on): a step's picture is fetched when it can be seen, not because
 *  the strip has a row for it. */
function useSeen(ref: React.RefObject<HTMLElement | null>): boolean {
  // Without an IntersectionObserver there is no way to tell: seen at once.
  const [seen, setSeen] = useState(() => typeof IntersectionObserver === 'undefined')
  useEffect(() => {
    const el = ref.current
    if (seen || !el) return
    const watch = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) setSeen(true)
      },
      { rootMargin: '200px' },
    )
    watch.observe(el)
    return () => watch.disconnect()
  }, [ref, seen])
  return seen
}

function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true
}

/**
 * One step's picture at `px` CSS pixels. Loaded through `fetch` -- not a bare
 * `<img src>` -- so it carries the sign-in the app's fetch interceptor adds:
 * with auth on, an `<img>` request has no Authorization header and the
 * picture route refuses it. Rendered at 2x on a high-density screen; fades in
 * when it arrives.
 */
export function FramePicture({
  branch,
  seq,
  alt,
  px = FRAME_PX,
}: {
  branch: string
  seq: number
  alt: string
  px?: number
}) {
  const scale = typeof window !== 'undefined' && window.devicePixelRatio > 1 ? 2 : 1
  const key = `${branch}:${seq}:${px * scale}`
  // The same step number is a different picture in another document, so
  // what this frame loaded is tagged with the document it was loaded in
  // (`epoch`) and shown only while that is still the open one -- never the
  // previous document's picture under the new tab.
  const documentGeneration = useDocumentStore((s) => s.epoch)
  const loadKey = `${documentGeneration}|${key}`
  const [loaded, setLoaded] = useState<{ key: string; url: string | null; failed: boolean } | null>(null)
  const kept = pictures.get(key)
  const url = kept ?? (loaded?.key === loadKey ? loaded.url : null)
  const failed = !kept && loaded?.key === loadKey && loaded.failed
  const holder = useRef<HTMLSpanElement>(null)
  const seen = useSeen(holder)
  useEffect(() => {
    if (!seen || pictures.has(key)) return
    let live = true
    const token = scopeToken()
    shareInFlight(pictureLoads, `${token.generation}|${key}`, () =>
      pictureSlots(() => fetch(framePictureUrl(branch, seq, px * scale)))
        .then((r) => (r.ok ? r.blob() : Promise.reject(new Error(`HTTP ${r.status}`))))
        .then((blob) => {
          const objectUrl = URL.createObjectURL(blob)
          // Fetched for a document that is no longer open: shown nowhere.
          if (!pictures.setIfCurrent(token, key, objectUrl)) {
            URL.revokeObjectURL(objectUrl)
            return null
          }
          return objectUrl
        }),
    )
      .then((objectUrl) => {
        if (objectUrl && live) setLoaded({ key: loadKey, url: objectUrl, failed: false })
      })
      .catch(() => {
        if (live) setLoaded({ key: loadKey, url: null, failed: true })
      })
    return () => {
      live = false
    }
  }, [seen, branch, seq, px, scale, key, loadKey])
  return (
    <span ref={holder} className="block h-full w-full">
      {failed ? (
        <span className="flex h-full w-full items-center justify-center text-[11px] text-muted-foreground">no picture</span>
      ) : url ? (
        <img
          src={url}
          width={px}
          height={px}
          alt={alt}
          draggable={false}
          className="block h-full w-full object-contain animate-in fade-in duration-300 motion-reduce:animate-none"
        />
      ) : null}
    </span>
  )
}

/** A sketch step's picture: the sketch itself (a render of the part has
 *  nothing of a sketch in it). */
function SketchThumb({ sketch }: { sketch: FinishedSketch }) {
  const lines = sketchThumb(sketch, FRAME_PX, 5)
  return (
    <svg width={FRAME_PX} height={FRAME_PX} viewBox={`0 0 ${FRAME_PX} ${FRAME_PX}`} aria-hidden className="block">
      {lines.map((l, i) => (
        <polyline
          key={i}
          points={l.points.map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`).join(' ')}
          fill="none"
          stroke="#3498db"
          strokeWidth={l.construction ? 0.8 : 1.4}
          strokeDasharray={l.construction ? '2 1.5' : undefined}
          strokeLinejoin="round"
        />
      ))}
    </svg>
  )
}

function TransportButton({
  label,
  onClick,
  children,
}: {
  label: string
  onClick: () => void
  children: React.ReactNode
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={onClick}
      className="grid h-7 w-7 place-items-center rounded-md text-foreground/80 transition-[background-color,transform] duration-150 hover:bg-accent/60 active:scale-90 motion-reduce:transition-none"
    >
      {children}
    </button>
  )
}

export function FilmStrip({
  chapters,
  branch = 'main',
  onFrameContextMenu,
}: {
  chapters: Chapter[]
  branch?: string
  onFrameContextMenu?: (e: React.MouseEvent, anchor: number) => void
}) {
  const viewing = useHistoryView((s) => s.step)
  const selectedChapter = useHistoryView((s) => s.selectedChapter)
  const view = useHistoryView((s) => s.view)
  // A finished sketch's step shows the sketch, and opens on double-click.
  const finished = useFinishedSketches()
  const sketchAt = new Map(finished.map((s) => [s.sequence, s]))
  const scroller = useRef<HTMLDivElement>(null)
  const dragRef = useRef(false)
  const [dragging, setDragging] = useState(false)
  const [playing, setPlaying] = useState(false)
  const anchors = chapters.map((c) => c.anchor)
  const count = chapters.length
  const last = count - 1

  // The clip the playhead is on: a past one, or the live end.
  const at = viewing === null ? last : Math.max(0, anchors.indexOf(viewing))

  const show = (i: number) => {
    const c = chapters[i]
    if (!c) return
    if (i === last) view(null)
    else if (viewing !== c.anchor) view(c.anchor, chapterTitle(c), branch)
  }

  // The clip under the pointer: the element actually there; past either end
  // of the track, the end clip.
  const indexAtPointer = (clientX: number, clientY: number) => {
    const el = scroller.current
    if (!el) return 0
    const hit = document.elementFromPoint(clientX, clientY)?.closest('li[data-frame]')
    if (hit && el.contains(hit)) return Number(hit.getAttribute('data-frame'))
    const left = el.getBoundingClientRect().left + STRIP_PAD_LEFT - el.scrollLeft
    return frameIndexAt(clientX, left, FRAME_PITCH, count)
  }

  // The history changed under a past view: if its step is gone, go live.
  useEffect(() => {
    if (viewing !== null && !anchors.includes(viewing)) view(null)
  })

  // Fetch the clips either side of the playhead, so stepping is instant.
  useEffect(() => {
    for (const i of [at - 1, at + 1]) {
      const c = chapters[i]
      if (c && i !== last) prefetchStep(c.anchor, branch)
    }
  }, [at, chapters, last, branch])

  // Play: one clip per beat, gliding, until the live end.
  useEffect(() => {
    if (!playing) return
    const t = window.setTimeout(() => {
      const next = nextPlayIndex(at, count)
      if (next === null) setPlaying(false)
      else show(next)
    }, PLAY_STEP_MS)
    return () => window.clearTimeout(t)
  })

  // Keep the playhead in view as it moves (smoothly, unless dragging).
  useLayoutEffect(() => {
    const el = scroller.current
    const clip = el?.querySelector<HTMLElement>(`li[data-frame="${at}"]`)
    if (!el || !clip) return
    const left = clip.offsetLeft
    const right = left + clip.offsetWidth
    if (left < el.scrollLeft + 24 || right > el.scrollLeft + el.clientWidth - 24) {
      el.scrollTo({
        left: Math.max(0, left - el.clientWidth / 2 + clip.offsetWidth / 2),
        behavior: dragRef.current || prefersReducedMotion() ? 'auto' : 'smooth',
      })
    }
  }, [at])

  const reduced = prefersReducedMotion()
  // The tray spans clip 0 .. the current clip, with a little air and the
  // handle outside the current clip's right edge.
  const trayWidth = at * FRAME_PITCH + (FRAME_PITCH - 8) + 14
  const stop = () => setPlaying(false)

  return (
    <div className="flex min-w-0 items-center gap-1 pl-2">
      {/* One Play button: the pictures get the bar (Varun 2026-11-18: "the
          buttons to the left of pictures are taking up too much space").
          Stepping is a click on a picture, the arrow keys, Home and End. */}
      <div className="flex shrink-0 items-center" role="group" aria-label="Transport">
        <TransportButton
          label={playing ? 'Pause' : 'Play the history'}
          onClick={() => {
            if (!playing && at === last) show(0)
            setPlaying((p) => !p)
          }}
        >
          {playing ? <Pause size={16} /> : <Play size={16} />}
        </TransportButton>
      </div>

      <div
        ref={scroller}
        role="slider"
        tabIndex={0}
        aria-label="History: drag the playhead or click a feature to see the part after it. Arrow keys step, Space plays, Esc returns to the live part."
        aria-valuemin={0}
        aria-valuemax={last}
        aria-valuenow={at}
        aria-valuetext={chapters[at] ? chapterTitle(chapters[at]) : undefined}
        onPointerDown={(e) => {
          if (e.button !== 0) return
          stop()
          dragRef.current = true
          setDragging(true)
          try {
            e.currentTarget.setPointerCapture(e.pointerId)
          } catch {
            // A synthetic pointer cannot be captured; the drag still works
            // while the pointer stays on the track.
          }
          show(indexAtPointer(e.clientX, e.clientY))
        }}
        onPointerMove={(e) => {
          if (dragRef.current) show(indexAtPointer(e.clientX, e.clientY))
        }}
        onPointerUp={(e) => {
          if (!dragRef.current) return
          dragRef.current = false
          setDragging(false)
          if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId)
        }}
        onKeyDown={(e) => {
          let next: number
          if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
            const step = stepTo(anchors, viewing, e.key === 'ArrowLeft' ? -1 : 1)
            next = step === null ? last : anchors.indexOf(step)
          } else if (e.key === 'Home') next = 0
          else if (e.key === 'End') next = last
          else if (e.key === ' ') {
            e.preventDefault()
            setPlaying((p) => !p)
            return
          } else return
          e.preventDefault()
          stop()
          show(next)
        }}
        className="relative min-w-0 cursor-grab touch-none select-none overflow-x-auto rounded-md outline-none focus-visible:ring-1 focus-visible:ring-ring active:cursor-grabbing [scrollbar-width:thin]"
      >
        <ol aria-hidden className="relative flex items-end gap-2 px-3 pb-1 pt-2">
          {chapters.map((c, i) => {
            const key = chapterIconKey(c.kind)
            const Icon = key ? ToolIcons[key] : Box
            const current = i === at
            const ahead = i > at
            const title = chapterTitle(c)
            const sketch = c.kind === 'sketch' ? sketchAt.get(c.anchor) : undefined
            const hover = sketch ? `${sketchWords(sketch)} -- double-click to edit` : title
            return (
              <li
                key={c.anchor}
                data-frame={i}
                onContextMenu={onFrameContextMenu ? (e) => onFrameContextMenu(e, c.anchor) : undefined}
                onDoubleClick={
                  sketch
                    ? () => {
                        void useSketchBench
                          .getState()
                          .editFeatureSketch([c.anchor], title)
                          .then((r) => {
                            if (!r.ok) void alertDialog({ title: `${title} cannot be opened`, body: r.reason })
                          })
                      }
                    : undefined
                }
                title={c.sound ? hover : `${hover} — not sound: ${c.refusals[0]?.reason ?? c.refusals[0]?.status ?? ''}`}
                className="flex shrink-0 flex-col items-center gap-0.5"
                style={{
                  width: CLIP_PX,
                  opacity: ahead ? 0.42 : 1,
                  transform: current ? 'translateY(-1px) scale(1.03)' : 'none',
                  transition: reduced ? 'none' : `transform 260ms ${GLIDE}, opacity 220ms ease-out`,
                }}
              >
                <div
                  className={cn(
                    'relative overflow-hidden rounded-md border bg-background',
                    current ? 'border-amber-500/70 shadow-[0_6px_14px_-6px_rgba(0,0,0,0.45)]' : 'border-border/60',
                    !current && selectedChapter === c.anchor && 'border-sky-500 ring-1 ring-sky-500',
                    !c.sound && 'border-destructive',
                  )}
                  style={{
                    width: FRAME_PX,
                    height: FRAME_PX,
                    transition: reduced ? 'none' : 'box-shadow 260ms ease-out, border-color 200ms ease-out',
                  }}
                >
                  {sketch ? (
                    <SketchThumb sketch={sketch} />
                  ) : (
                    <FramePicture key={`${branch}:${c.anchor}`} branch={branch} seq={c.anchor} alt={`The part after ${title}`} />
                  )}
                  <span className="absolute left-0 top-0">
                    <Icon size={14} />
                  </span>
                  {!c.sound ? (
                    <span className="absolute right-0 top-0">
                      <X size={12} />
                    </span>
                  ) : null}
                </div>
                <span
                  className={cn(
                    'line-clamp-2 w-full break-words text-center text-[11px] leading-[13px]',
                    current ? 'font-medium text-foreground' : 'text-muted-foreground',
                  )}
                >
                  {title}
                </span>
              </li>
            )
          })}
          {/* The tray (Varun 2026-11-13: "a complete orange outside the
              pictures that acts like a loading tray" -- the trim frame of
              iOS Photos): an orange frame round every clip from the first up
              to the current one, its right edge a handle. Inside the tray is
              in the part shown; outside is not yet. It grows and shrinks on
              the glide curve, and follows the pointer exactly while
              dragging. */}
          <span
            aria-hidden
            className="pointer-events-none absolute bottom-0 top-1 rounded-lg border-2 border-amber-500 bg-amber-500/[0.07]"
            style={{
              left: STRIP_PAD_LEFT - 5,
              width: trayWidth,
              transition: dragging || reduced ? 'none' : `width ${GLIDE_MS}ms ${GLIDE}`,
            }}
          >
            <span className="absolute -right-[2px] bottom-[-2px] top-[-2px] flex w-[9px] flex-col items-center justify-center gap-[3px] rounded-r-lg bg-amber-500">
              <span className="h-[3px] w-[3px] rounded-full bg-background/90" />
              <span className="h-[3px] w-[3px] rounded-full bg-background/90" />
              <span className="h-[3px] w-[3px] rounded-full bg-background/90" />
            </span>
          </span>
        </ol>
      </div>

      <span className="shrink-0 px-1 text-[11px] tabular-nums text-muted-foreground">
        {at + 1}/{count}
      </span>
    </div>
  )
}
