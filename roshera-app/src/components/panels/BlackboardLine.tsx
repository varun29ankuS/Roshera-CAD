import { useState, useCallback, useContext, useMemo } from 'react'
import { stringify as yamlStringify } from 'yaml'
import { cn } from '@/lib/utils'
import { processBlackboardMessage } from '@/lib/ai-client'
import { sendPrompt } from '@/lib/blackboard-composer'
import { detectEnumeratedChoices } from '@/lib/blackboard-cards'
import { classifyBlackboardContent } from '@/lib/blackboard-content'
import { lineVerdict, type LineVerdict } from '@/lib/blackboard-line-state'
import { useSceneStore } from '@/stores/scene-store'
import { useBlackboardStore, type BlackboardLine as Line } from '@/stores/blackboard-store'
import { fetchTransport, makeConceptBuildAction } from '@/lib/concept-run'
import { refreshSceneFromServer } from '@/lib/ws-bridge'

/** The API origin ('' = same origin, through the dev proxy). */
const API_BASE = import.meta.env.VITE_API_URL || ''
import { MessageMarkdown } from './MessageMarkdown'
import { TurnStatusLine } from './TurnStatusLine'
import { StreamingLineText } from './StreamingLineText'
import {
  ExpandableProse,
  FailedTurnBlock,
  LeadAndWorking,
  ToolCallRow,
  type ParsedToolCall,
  type ToolCallStatus,
} from './BlackboardMessageParts'
import { RevealContext } from './cards/reveal-context'
import { printLine, usePrintRun } from './cards/PrintReveal'
import { shouldPrint } from '@/lib/print-reveal'
import { BoardPreviewContext, CardActionsContext, type CardActions } from './cards/card-actions-context'
import { DetectedChoicesCard } from './cards/DetectedChoicesCard'
import {
  Bot,
  User,
  Wrench,
  Trash2,
  Check,
  X,
  CircleSlash,
} from '@/components/ui/icons'
import type { AgentTurnStatus } from '@/stores/blackboard-store'
import { splitSelection } from '@/lib/selection-attachment'
import { LineSelectionChips } from './SelectionChips'
import { splitAttachments } from '@/lib/prompt-attachments'
import { LineAttachmentChips } from './AttachmentChips'
import { isStepOnlyLine, splitWorking } from '@/lib/blackboard-turns'

interface Props {
  line: Line
  onCommit: (id: string, text: string) => void
  onDelete: (id: string) => void
  /** True while this line is receiving streamed agent text — routes display
   *  through the buffered renderer (math/cards typeset only when complete). */
  streaming?: boolean
  /** Ends the in-flight turn (`session/cancel`). Only rendered while
   *  `streaming` — a user who thinks the turn has hung can end it rather
   *  than reload the page. See `cancelAcpTurn` (`lib/acp-blackboard.ts`). */
  onCancel?: () => void
}

/**
 * ORIGIN MARKER — shape says who wrote it, colour says what happened.
 * ---------------------------------------------------------------------
 * The leading marker already carries authorship (Bot / User / Wrench,
 * below). This is its second, colour channel: when the line carries a
 * verdict (`lineVerdict`, from the line's own fenced `roshera:*` cards —
 * never invented), the SAME marker's fill and ring pick up that verdict's
 * colour — emerald pass / red fail / amber inconclusive, the exact
 * vocabulary `cards/card-chrome.tsx`'s `Claim` already uses for a
 * certificate's tri-state glyphs. No second column, no new icon: the shape
 * (which icon sits inside the circle) never changes, only the circle's own
 * colour does. A line with no verdict keeps today's neutral per-author
 * fill — most lines have no state and must not acquire a decorative one.
 */
const VERDICT_MARKER: Record<LineVerdict, { fill: string; icon: string }> = {
  pass: { fill: 'bg-emerald-500/20 ring-1 ring-emerald-500/60', icon: 'text-emerald-600 dark:text-emerald-400' },
  fail: { fill: 'bg-red-500/20 ring-1 ring-red-500/60', icon: 'text-red-600 dark:text-red-400' },
  inconclusive: {
    fill: 'bg-caution-wash ring-1 ring-caution-border',
    icon: 'text-caution ',
  },
}

/** Hover/`aria-label` detail — the pass/fail/inconclusive fact is legible
 *  from the marker's colour alone, but the full sentence is one hover away
 *  (never the only way to read it, per the "no mouse" rule). */
function verdictDetail(verdict: LineVerdict): string {
  switch (verdict) {
    case 'pass':
      return 'carries a certified pass'
    case 'fail':
      return 'carries a proven failure'
    case 'inconclusive':
      return 'carries an inconclusive/unverifiable result — not checked as a pass or a fail'
  }
}

/** The ACP statuses `lib/acp-blackboard.ts` forwards verbatim. Closed set:
 *  anything else makes `parseToolCallLine` decline the line entirely. */
const TOOL_STATUSES: readonly ToolCallStatus[] = [
  'pending',
  'in_progress',
  'completed',
  'failed',
]

/**
 * `⚙ <title> — <status>` — the one line shape `lib/acp-blackboard.ts`'s
 * `renderToolLine` writes for a tool call, optionally followed by a blank
 * line and a validated `roshera:*` card fence.
 *
 * Recognising a format produced in `lib/` from the component that renders
 * it is the pattern this panel already uses for `isBuildStepLine`
 * ("Created **…**") and `detectEnumeratedChoices` ("Option A: …"): narrow,
 * anchored at both ends, and DECLINING rather than guessing. The `—`
 * separator also occurs inside tool titles, so the status is matched
 * against the closed set above at the END of the header, never by
 * splitting on the first dash.
 */
function parseToolCallLine(text: string): ParsedToolCall | null {
  const newline = text.indexOf('\n')
  const head = (newline === -1 ? text : text.slice(0, newline)).trim()
  if (!head.startsWith('⚙')) return null
  const match = /^⚙\s+(.+?)\s+—\s+([a-z_]+)$/.exec(head)
  if (!match) return null
  const status = TOOL_STATUSES.find((s) => s === match[2])
  if (!status) return null
  const body = newline === -1 ? '' : text.slice(newline).trim()
  return { title: match[1].trim(), status, body: body.length > 0 ? body : null }
}

/**
 * TERMINAL-STATUS GLYPH
 * ----------------------
 * Prefixes a settled agent line with how its turn ended, using the
 * Check/X/CircleSlash glyphs of `cards/card-chrome.tsx`'s `Claim`. This is
 * NOT a geometry verdict: it says the turn completed, failed, or was
 * cancelled, nothing about whether the resulting part is sound. So a
 * completed turn's tick is MUTED, never emerald (2026-11-18): an emerald
 * tick beside the reply read as "certified" at a glance. Emerald is spent
 * only on certificates — the cards, and the turn's evidence strip
 * (`TurnEvidenceStrip.tsx`). Failed stays red, cancelled amber.
 */
function TurnStatusGlyph({ status }: { status: AgentTurnStatus }) {
  const title =
    status === 'completed'
      ? 'Turn completed'
      : status === 'failed'
        ? 'Turn failed'
        : 'Turn cancelled'
  return (
    <span
      className={cn(
        'mt-0.5 inline-flex shrink-0',
        // Muted, not emerald: "the turn ended" must not read as "the part
        // is sound" at a glance. Emerald belongs to certificates alone —
        // the turn's verdict is the evidence strip after its last line.
        status === 'completed' && 'text-muted-foreground/70',
        status === 'failed' && 'text-red-600 dark:text-red-400',
        status === 'cancelled' && 'text-caution ',
      )}
      title={title}
      aria-label={title}
    >
      {status === 'completed' ? (
        <Check size={12} />
      ) : status === 'failed' ? (
        <X size={12} />
      ) : (
        <CircleSlash size={12} />
      )}
    </span>
  )
}

/**
 * PART TAG — which part a UNIONED legacy line was about.
 * ---------------------------------------------------------------------
 * The blackboard became one notebook per document on 2026-08-04; before
 * that, a line could live in its own part's notebook. Those lines are not
 * gone — the backend's read-side union surfaces them here too (`partId` /
 * `partUuid` on the line, set only by that union — see
 * `stores/blackboard-store.ts`'s doc). This is the one place that
 * association is still visible: resolve `partUuid` against the live scene
 * (the same id `scene-store`'s `objects` map is keyed by) to show a name,
 * falling back to the bare numeric id when the part is no longer
 * registered (deleted/retired) — `partId` alone still proves the line WAS
 * about a part, even with nothing left to look up.
 */
function PartTag({ line }: { line: Line }) {
  const name = useSceneStore((s) =>
    line.partUuid ? s.objects.get(line.partUuid)?.name : undefined,
  )
  if (line.partId === undefined) return null
  const label = name ?? `part ${line.partId}`
  return (
    <span
      className="ml-1 text-[11px] text-muted-foreground/50"
      title="Written in this part's own notebook before the blackboard became one notebook per document — carried into the document view here."
    >
      · {label}
    </span>
  )
}

/**
 * One Blackboard line, rendered through `MessageMarkdown` (markdown +
 * KaTeX math). **Read-only** — no line is editable, whoever wrote it.
 *
 * The notebook is a record. Editing let a certificate, a refusal or an
 * agent's own reasoning be rewritten in place, and the result still looked
 * like something its author had written; nothing on screen distinguished
 * an original from an alteration. Deleting survives, because a deletion is
 * visible: the line is gone and the event log says so. New text comes from
 * the composer, which is the only thing that produces a line.
 *
 * Origin shows in the leading marker — SHAPE says who wrote it (agent →
 * bot, user → person, system → wrench), COLOUR says what that line's own
 * certificate concluded.
 */
export function BlackboardLine({ line, onCommit, onDelete, streaming = false }: Props) {
  // No edit state. The notebook is read-only as of 2026-08-01 — a textarea,
  // a draft, an autosize effect and commit/cancel/keydown handlers all lived
  // here to serve `setEditing(true)`, which no longer exists. They are gone
  // rather than left unreachable: dead UI machinery in a file whose whole
  // point is now that the record cannot be rewritten is exactly the kind of
  // thing a later reader reinstates by accident.

  // Chalk-reveal gate, decided ONCE at mount: only agent content that just
  // arrived animates (actively streaming, or created moments ago). Persisted
  // history re-renders instantly — the reveal is for arrival, not reload.
  // Every voice prints when it arrives (the app's own lines too -- an export
  // result, a kernel certificate), not only the agent's.
  const [reveal] = useState(() => ({
    animate: shouldPrint({ createdAt: line.createdAt, streaming }, Date.now(), false),
  }))
  // The entry itself is one printed line; a card inside it then prints its
  // own rows. Text still streaming in is already arriving piece by piece.
  const entryPrint = usePrintRun(reveal.animate && !streaming, 1)

  // Answering a Choices card (`cards/ChoicesCard.tsx`) does two things: sends
  // the clicked option's value as the next turn, and rewrites THIS line's
  // own text so the fence carries `selected: <value>` — the board's normal
  // edit path (`onCommit`, same as a manual edit), not extra component
  // state, so the answer survives reload and shows in the event log like
  // any other change to the line. `rawSource` is the exact fence body the
  // card rendered from; if it is not found verbatim in the current text
  // (the line was edited or reloaded from elsewhere between render and
  // click), this is a no-op — never guess which fence to rewrite.
  const selectChoice = useCallback(
    (rawSource: string, value: string) => {
      const escaped = rawSource.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
      const fenceRe = new RegExp('```roshera:choices\\n' + escaped + '\\n?```')
      const match = fenceRe.exec(line.text)
      if (match) {
        const selectedLine = yamlStringify({ selected: value }).trimEnd()
        const nextBody = `${rawSource}\n${selectedLine}`
        const nextText =
          line.text.slice(0, match.index) +
          '```roshera:choices\n' +
          nextBody +
          '\n```' +
          line.text.slice(match.index + match[0].length)
        onCommit(line.id, nextText)
      }
      // Through the queue-visible wrapper, not the raw transport: a choice
      // clicked while a turn is in flight is the exact silent-queue case
      // (Varun, 2026-08-01) — the composer's queue strip now shows it as
      // received-and-waiting instead of nothing happening for 60–90s.
      void sendPrompt(value, processBlackboardMessage)
    },
    [line.id, line.text, onCommit],
  )
  // A DetectedChoicesCard option was clicked (`cards/DetectedChoicesCard.tsx`)
  // — an "Option A: …" enumeration the agent wrote as prose, not a
  // `roshera:choices` fence. Unlike `selectChoice`, there is nothing to
  // rewrite in the line's own text (no fence to mark `selected:` on): the
  // agent's prose stays exactly as written, and this only sends the
  // option's own text as the next turn, same as `processBlackboardMessage`
  // does for anything the user types.
  const sendDetectedChoice = useCallback((value: string) => {
    // Queue-visible for the same reason as `selectChoice` above.
    void sendPrompt(value, processBlackboardMessage)
  }, [])
  // A Concept card's "Build this one" (`cards/ConceptCard.tsx`): built
  // DETERMINISTICALLY -- the playbook's own recipe -> program translation run
  // against the kernel's REST routes (`lib/concept-run.ts`), never a chat turn
  // for the agent to reinterpret. The outcome goes on the board as a system
  // line: the built part's kernel certificate, or the reason it was not built.
  const buildConcept = useMemo(
    () =>
      makeConceptBuildAction({
        // Looked up per call, so the auth interceptor installed on window.fetch
        // (lib/auth.ts) always attaches the current token.
        transport: fetchTransport((input, init) => window.fetch(input, init), API_BASE),
        post: (text) => {
          useBlackboardStore.getState().addLine(text, 'system')
        },
        refreshScene: refreshSceneFromServer,
      }),
    [],
  )
  const preview = useContext(BoardPreviewContext)
  const ownActions = useMemo<CardActions>(
    () => ({ selectChoice, sendDetectedChoice, buildConcept, lineId: line.id }),
    [selectChoice, sendDetectedChoice, buildConcept, line.id],
  )
  // A preview board (the fixtures gallery) captures card clicks instead.
  const cardActions = preview ?? ownActions

  const isAgent = line.author === 'agent'
  // `.goosehints` tells the agent to ask a closed-set question as a
  // `roshera:choices` fence; the agent can ignore that instruction (it's
  // steering), so the board enforces the outcome as a constraint instead —
  // detect the agent's OWN "Option A: … Option B: …" enumeration and offer
  // buttons underneath it regardless. Gated to agent authorship here (never
  // user or system lines) and to the settled render only: mid-stream, a
  // still-arriving "Option B:" line would flicker buttons in and out and
  // could be clicked before its text has finished arriving.
  const detectedChoices = useMemo(
    () => (isAgent && !streaming ? detectEnumeratedChoices(line.text) : null),
    [isAgent, streaming, line.text],
  )
  const isSystem = line.author === 'system'

  // A user's message carries the selection it was sent with as a trailing
  // `roshera:selection` block (`lib/selection-attachment.ts`). The board
  // shows the words and the selection as chips, never the raw block --
  // derived from the stored text, so a reload shows the same.
  // After the selection block, a trailing `roshera:attachments` block
  // records the images and drawings the agent was given
  // (`lib/prompt-attachments.ts`): shown as small pictures with their names
  // and page counts, never as the block.
  const sent = useMemo(() => {
    if (line.author !== 'user') return null
    const files = splitAttachments(line.text)
    const selection = splitSelection(files.prose)
    return { prose: selection.prose, attachment: selection.attachment, files: files.records }
  }, [line.author, line.text])
  const shownText = sent ? sent.prose : line.text

  // Content class decides both editability and shape (see
  // `lib/blackboard-content.ts`'s module doc). `evidence` is machine-
  // authored or verbatim-forwarded — the kernel's own testimony — and gets
  // NO edit path at all, not a disabled one. That is now true of EVERY
  // class, not just evidence — the notebook became read-only on
  // 2026-08-01. The class still decides how a line READS: `reasoning` gets
  // the readable lane, `evidence` is quieter and denser, `control` reads
  // as interactive.
  const contentClass = classifyBlackboardContent(line)
  const isEvidence = contentClass === 'evidence'
  const isControl = contentClass === 'control'

  // A tool call the agent transport reported (`lib/acp-blackboard.ts`'s
  // `renderToolLine`) — its own shape, a chip row, rather than a sentence
  // in the evidence lane. System authorship is required: the `⚙ … — status`
  // header is a format only that writer produces, and a person or the model
  // typing the same characters must not be re-rendered as machinery.
  const toolCall = useMemo(
    () => (isSystem && !streaming ? parseToolCallLine(line.text) : null),
    [isSystem, streaming, line.text],
  )

  // A turn that ended in failure gets a designed block instead of a
  // paragraph — keyed on the store's typed `turnStatus`, never on the word
  // "failed" appearing in prose. The one exception is a failure that
  // already carries a fenced `roshera:*` card (a kernel refusal riding the
  // JSON-RPC error payload — see `describeAcpTurnFailure`): that card is
  // the better rendering of itself, so the line stays on the normal path
  // and keeps its terminal glyph rather than nesting a card inside a block.
  const failedTurn =
    isAgent &&
    !streaming &&
    line.turnStatus === 'failed' &&
    !line.text.includes('```roshera:') &&
    line.text.trim().length > 0

  // Colour channel for the origin marker — derived ONLY from this line's
  // own fenced verdict cards (never streaming text mid-arrival: an unclosed
  // fence simply does not match yet, so the marker stays neutral until the
  // card itself is complete, same as the card renderer).
  const verdict = useMemo(() => lineVerdict(line.text), [line.text])
  const authorLabel = isAgent ? 'Agent-authored' : isSystem ? 'App-generated' : 'You'
  const markerTitle = verdict ? `${authorLabel} — ${verdictDetail(verdict)}` : authorLabel

  // AUTHORSHIP WITHOUT COLOUR — position, weight, SURFACE.
  // -------------------------------------------------------
  // "difficult to differentiate between ai and user" (Varun, 2026-08-01):
  // authorship was carried only by the ~10px marker glyph, which fails the
  // readable-without-a-mouse bar at a scan. Verdict colour is unavailable —
  // the marker's fill already spends it on the line's certificate — so the
  // free channels are position, weight and shape: the USER's lines are
  // indented (the ask steps in; the agent's work stays flush as the body of
  // the notebook), set at medium weight, and — since 2026-08-09 — drawn
  // inside a shrink-wrapped, faintly-tinted container while every other
  // voice runs the full lane unboxed. Indent and weight alone were still
  // too quiet at arm's length; a container is the largest difference
  // available that costs no colour the verdict channel needs (the tint is
  // the app's primary, never emerald/red/amber/sky).
  // A left rule was rejected for this job: `control` lines already use a
  // ruled shape (sky, "awaiting your choice") and a second ruled family
  // would blur that. Evidence stays flush, dim and dense — still visibly
  // subordinate to both voices.
  const isUser = !isAgent && !isSystem

  // A line that is only step rows (round B1): drawn as the rows themselves,
  // with no author marker, so a turn's operations read as one work log.
  if (!streaming && !isUser && isStepOnlyLine(line.text)) {
    return (
      <div data-line-id={line.id} className="group/line flex items-start gap-1 rounded-md px-2 py-0">
        <div className="min-w-0 flex-1">
          <CardActionsContext.Provider value={cardActions}>
            <RevealContext.Provider value={reveal}>
              <MessageMarkdown content={line.text} />
            </RevealContext.Provider>
          </CardActionsContext.Provider>
        </div>
        <button
          type="button"
          onClick={() => onDelete(line.id)}
          className="cad-icon-btn mt-0.5 h-5 w-5 shrink-0 opacity-0 transition-opacity group-hover/line:opacity-60 hover:opacity-100"
          title="Delete line"
          aria-label="Delete line"
        >
          <Trash2 size={11} />
        </button>
      </div>
    )
  }

  // The agent's words: a lead of one or two sentences, the working behind
  // "show working" (`splitWorking`). Only settled agent prose; never a card.
  const split = isAgent && !streaming ? splitWorking(shownText) : null

  return (
    <div
      // The evidence strip's marks scroll to their card's line by this id.
      data-line-id={line.id}
      className={cn(
        // Tight gutters: every pixel of a narrow dock goes to the text's
        // measure, so a sentence is not broken every few words.
        'group/line flex items-start gap-1.5 px-2 py-1.5 hover:bg-accent/50 rounded-md',
        isUser && 'ml-6',
      )}
    >
      {/* Origin marker — shape (icon) says who wrote it; colour says what
          happened, when this line carries a verdict. */}
      <div
        className={cn(
          'mt-1 flex h-4 w-4 shrink-0 items-center justify-center rounded-full',
          verdict
            ? VERDICT_MARKER[verdict].fill
            : isAgent
              ? 'bg-accent'
              : isSystem
                ? 'bg-muted-foreground/20'
                : 'bg-primary/20',
        )}
        title={markerTitle}
        aria-label={markerTitle}
      >
        {isAgent ? (
          <Bot size={10} className={verdict ? VERDICT_MARKER[verdict].icon : 'text-foreground'} />
        ) : isSystem ? (
          <Wrench size={9} className={verdict ? VERDICT_MARKER[verdict].icon : 'text-muted-foreground'} />
        ) : (
          <User size={10} className={verdict ? VERDICT_MARKER[verdict].icon : 'text-primary'} />
        )}
      </div>

      <div className="min-w-0 flex-1" {...printLine(entryPrint.printing, 0)}>
        {streaming ? (
          // Not a <button> — a turn in flight is not editable, and a stop
          // control lives inside this block (nested <button>s are invalid).
          // Content is measure-capped at 72ch everywhere below (streaming,
          // evidence, prose): the panel is 50rem wide and full-bleed body
          // text at that width is unreadable — vault ui-pass-spec §1 sets
          // the measure at ~68–75ch.
          // The in-flight message is the one line on the board that is
          // still changing, so it gets a surface of its own: a live primary
          // rule and a faint wash, matching the header's own primary
          // "writing" pulse. Both vanish the moment the turn settles — the
          // message drops back into the flush notebook body — so "live" is
          // never a state a finished line can be mistaken for. Deliberately
          // NOT height-capped: clamping the text currently arriving would
          // fight the board's scroll-to-newest.
          <div className="w-full max-w-[72ch] select-text rounded-sm border-l-2 border-primary/50 bg-primary/[0.03] pl-2 text-left text-sm leading-relaxed text-foreground/90">
            {line.text.trim() && (
              <CardActionsContext.Provider value={cardActions}>
                <RevealContext.Provider value={reveal}>
                  <StreamingLineText text={line.text} />
                </RevealContext.Provider>
              </CardActionsContext.Provider>
            )}
            {/* What the agent is doing, where the reply is arriving -- in
                place of a blinking cursor (Varun 2026-11-14: "users don't
                need to see a blinking cursor"). */}
            <TurnStatusLine />
          </div>
        ) : toolCall ? (
          // A tool call reads as a chip row — mono name, status glyph +
          // word, payload behind a visible button. See `ToolCallRow` for
          // why there is no duration and no argument summary.
          <div className="select-text text-left">
            <ToolCallRow call={toolCall} />
          </div>
        ) : isEvidence ? (
          // Evidence: the kernel's own testimony (a certificate fence, a
          // "Created …" echo, app bookkeeping). The edit path is ABSENT,
          // not disabled — no onClick, no setEditing, no "Click to edit"
          // title. Denser and quieter than prose: this is the record, not
          // the argument. Text stays selectable; deleting stays allowed
          // (a deletion is visible, an edit is invisible and looks
          // authored — that is the whole distinction).
          // Quieter than prose, never faint: 13 px at 80% (Varun 2026-11-27 --
          // 12 px at 60% had to be studied rather than read).
          <div className="flex w-full items-start gap-1.5 select-text text-left text-[13px] leading-normal text-foreground/80">
            {isAgent && line.turnStatus && <TurnStatusGlyph status={line.turnStatus} />}
            <span className="min-w-0 max-w-[72ch] flex-1">
              {line.text.trim() ? (
                <CardActionsContext.Provider value={cardActions}>
                  <RevealContext.Provider value={reveal}>
                    <MessageMarkdown content={line.text} />
                  </RevealContext.Provider>
                </CardActionsContext.Provider>
              ) : (
                <span className="italic text-muted-foreground/70">Empty line</span>
              )}
              {isSystem && line.repeatCount !== undefined && line.repeatCount > 1 && (
                <span
                  className="ml-1 text-[11px] text-muted-foreground/50"
                  title={`Reposted ${line.repeatCount} times — identical consecutive lines collapse into one`}
                >
                  (×{line.repeatCount})
                </span>
              )}
              <PartTag line={line} />
            </span>
          </div>
        ) : (
          // Not editable, and not a <button>. The notebook is a RECORD:
          // every line is now read-only, evidence and prose alike (Varun,
          // 2026-08-01 — "stop the ability to edit the text in blackboard").
          // Writing happens in the composer, which is the only place that
          // produces a line; the transcript stops being a scratchpad you can
          // silently rewrite after the fact.
          //
          // Dropping the <button> also fixes a latent invalidity: a `control`
          // line renders ChoicesCard/DetectedChoicesCard INSIDE this element,
          // so the old markup nested buttons inside a button.
          //
          // `onCommit` survives and is still used — `selectChoice` writes the
          // chosen option back into the line. That is a programmatic record
          // of an answer, not a person retyping the kernel.
          <div
            className={cn(
              'flex items-start gap-1.5 select-text text-left text-sm leading-relaxed text-foreground',
              // The user's container shrink-wraps its own words; every
              // other voice runs the full lane. A one-line ask therefore
              // reads as a small object against a full-bleed paragraph —
              // the difference is visible before a single word is read.
              isUser ? 'w-fit max-w-full' : 'w-full',
              // Weight channel of the authorship split (see the comment on
              // the row wrapper): the user's ask reads medium against the
              // agent's regular-weight working prose. Same size, same ramp.
              //
              // Plus a SURFACE channel, added 2026-08-09: the user's line
              // sits in a real container — rounded, faintly filled, hairline
              // bordered — while the agent's prose stays flush and unboxed
              // as the body of the notebook. Indent and weight alone were
              // too quiet to read at arm's length, and colour was already
              // spoken for (the marker's fill carries the line's verdict),
              // so shape is the free channel. The tint is the app's own
              // primary, never one of the verdict hues.
              isUser && 'font-medium',
              isUser && 'rounded-lg border border-primary/25 bg-primary/[0.06] px-2.5 py-1.5',
              // Control: a closed-set question — reads as interactive.
              // Reuses card-chrome's `info` (sky) accent, the same colour
              // ChoicesCard/DetectedChoicesCard already use for "awaiting
              // your choice" — state, not decoration.
              isControl &&
                'rounded-sm border-l-2 border-sky-500/40 bg-sky-500/[0.04] pl-1.5 hover:bg-sky-500/[0.08]',
            )}
          >
            {/* The terminal glyph is suppressed for a failed turn: the
                block below carries its own cross and the word, so a second
                mark in the gutter would say the same thing twice. */}
            {isAgent && line.turnStatus && !failedTurn && (
              <TurnStatusGlyph status={line.turnStatus} />
            )}
            <span className="min-w-0 max-w-[72ch] flex-1">
              {failedTurn ? (
                <FailedTurnBlock text={line.text} />
              ) : shownText.trim() ? (
                <CardActionsContext.Provider value={cardActions}>
                  <RevealContext.Provider value={reveal}>
                    {/* Only the prose is height-capped; the choice buttons
                        below it are a control and must never sit behind a
 "show more". */}
                    {split && split.working !== null ? (
                      <LeadAndWorking lead={split.lead} working={split.working} render={(md) => <MessageMarkdown content={md} />} />
                    ) : (
                      <ExpandableProse source={shownText}>
                        <MessageMarkdown content={shownText} />
                      </ExpandableProse>
                    )}
                    {detectedChoices && <DetectedChoicesCard set={detectedChoices} />}
                  </RevealContext.Provider>
                </CardActionsContext.Provider>
              ) : sent?.files || sent?.attachment ? null : (
                <span className="italic text-muted-foreground/70">Empty line</span>
              )}
              {sent?.attachment && <LineSelectionChips attachment={sent.attachment} />}
              {sent?.files && <LineAttachmentChips lineId={line.id} records={sent.files} />}
              {isSystem && line.repeatCount !== undefined && line.repeatCount > 1 && (
                <span
                  className="ml-1 text-[11px] text-muted-foreground/60"
                  title={`Reposted ${line.repeatCount} times — identical consecutive lines collapse into one`}
                >
                  (×{line.repeatCount})
                </span>
              )}
              <PartTag line={line} />
            </span>
          </div>
        )}
      </div>

      {/* Delete stays. A deletion is VISIBLE — the line is gone and the
          event log says who removed it. An edit was invisible: the altered
          text still looked like something its author wrote. That asymmetry
          is why one survived read-only and the other did not. */}
      {
        <button
          type="button"
          onClick={() => onDelete(line.id)}
          className="cad-icon-btn mt-0.5 h-5 w-5 shrink-0 opacity-0 transition-opacity group-hover/line:opacity-60 hover:opacity-100"
          title="Delete line"
          aria-label="Delete line"
        >
          <Trash2 size={11} />
        </button>
      }
    </div>
  )
}
