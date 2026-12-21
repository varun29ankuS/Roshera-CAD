import { useRef, useEffect, useState, useCallback, useMemo } from 'react'
import { useChapters } from '@/hooks/use-chapters'
import { suggestPrompts } from '@/lib/suggestions'
import { PermissionCard, PermissionStrip } from './PermissionCard'
import { useAcpPermissionStore } from '@/stores/acp-permission-store'
import { ApprovalCountBadge, ApprovalStack } from './cards/ApprovalCard'
import { approvals, useApprovalPolling, useApprovals } from '@/stores/approvals-store'
import { awaitingCount } from '@/lib/approvals'
import { useBlackboardStore } from '@/stores/blackboard-store'
import { useAcpSessionStore } from '@/stores/acp-session-store'
import { useWSStore } from '@/stores/ws-store'
import { cn } from '@/lib/utils'
import { processBlackboardMessage } from '@/lib/ai-client'
import { cancelAcpTurn } from '@/lib/acp-blackboard'
import { groupBlackboardByCheckpoint, type CheckpointMarker } from '@/lib/blackboard-groups'
import { turnsByFirstLine } from '@/lib/blackboard-turns'
import { isAtTail } from '@/lib/blackboard-scroll'
import {
  loadDraft,
  saveDraft,
  loadPromptHistory,
  pushPromptHistory,
  savePromptHistory,
  sendPrompt,
  useTurnQueue,
  waitingTurns,
  COMPOSER_TEXT_EVENT,
  withComposerText,
} from '@/lib/blackboard-composer'
import { BlackboardSection } from './BlackboardSection'
import { ComposerSelectionChips } from './SelectionChips'
import { useSelectionChips } from '@/hooks/use-selection-chips'
import { attachSelection, messageText } from '@/lib/selection-attachment'
import { ComposerAttachmentChips } from './AttachmentChips'
import { useComposerAttachments } from '@/hooks/use-composer-attachments'
import { ACCEPTED_FILES, checkPromptLimits } from '@/lib/prompt-attachments'
import { Button } from '@/components/ui/button'
import { Paperclip } from 'lucide-react'
import {
  AlertTriangle,
  NotebookPen,
  Send,
  ChevronDown,
  GripHorizontal,
  Plus,
  Trash2,
  Clock,
  Bot,
  User,
  Wrench,
  Check,
  X,
  CircleSlash,
  ShieldCheck,
} from '@/components/ui/icons'
import { VendorMark } from '@/components/settings/vendor-marks'
import { useAgentUiStore } from '@/stores/agent-ui-store'
import { agentChip, modelOptions } from '@/lib/agent-chip'
import { switchAgentModel } from '@/lib/agent-model'
import { TurnStatusLine } from './TurnStatusLine'
import { useDocumentStore } from '@/stores/document-store'

/**
 * BLACKBOARD
 * ==========
 * A wide, editable, logged document that supersedes the chat-transcript UX.
 * The body is a document of independently-editable lines (no message bubbles).
 * The agent writes replies as editable lines; the user can edit any line and
 * add their own. Every create/edit/delete is event-sourced + persisted by the
 * blackboard store (localStorage today, backend-swappable seam).
 *
 * Width note: the legacy AI chat panel was `w-80` (20rem). Per spec this panel
 * is 2.5× as wide → `w-[50rem]` (50rem / 800px), capped to the viewport so the
 * 3D scene stays usable on narrow screens.
 */
const compactCount = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 })

/** Render `usage_update`'s `used` (`AcpSessionStats.tokensUsed`,
 *  `stores/acp-session-store.ts`) as a running token total. Measured live
 *  (2026-07-31): a real turn reported
 *  `{"sessionUpdate":"usage_update","used":359346,"size":128000}` — `used`
 *  is CUMULATIVE tokens consumed across the whole session, `size` is the
 *  static context window; they are not comparable, and `used` legitimately
 *  exceeds `size` once a session runs long (359346/128000 → a meaningless
 *  280%). No `usage_update` field observed on the wire reports current
 *  context OCCUPANCY (how full the window is right now), so there is no
 *  honest percentage to compute — this renders the total alone, never a
 *  used/size ratio, and never clamps to 100% (that would hide the truth
 *  rather than tell it). */
function formatContextUsage(used: number): string {
  return `${compactCount.format(used)} tokens`
}

/** What the header says about tokens, and why it says it that way.
 *
 *  The session total alone was technically true and practically
 *  misleading: shown beside a just-finished action it reads as that
 *  action's price. Measured 2026-08-01 — "clear the viewport" made two
 *  tool calls and replied in 51 characters while the header read ~70k,
 *  a total accumulated across three prompts.
 *
 *  So the turn's own figure leads and the session total is explicitly
 *  labelled behind it. Both are counts of tokens MOVED, never cost:
 *  most of a turn's figure is context re-sent on each round-trip, and
 *  re-sent context bills far below fresh input. The wire gives one
 *  scalar with no split, so no breakdown is offered — an invented one
 *  would be worse than none. */
const TOKENS_TITLE =
  'Tokens moved, not cost. Most of a turn is context re-sent on every ' +
  'round-trip, and re-sent context bills far below fresh input. The ' +
  'session figure accumulates across all turns.'

/** How heavy the last turn was, as a colour on the bolt.
 *
 *  Deliberately NOT a percentage of the context window. `used` is
 *  cumulative and legitimately exceeds `size`, so any ratio against the
 *  window is meaningless — that is the same trap the header already
 *  refuses in `formatContextUsage`. These are bands on the TURN's own
 *  size, calibrated against measured turns: a trivial action that made two
 *  tool calls still moved ~33k because every round-trip replays the whole
 *  context, so "light" has to start well above zero or everything would
 *  read as heavy.
 *
 *  The colour says how much moved, never how much it cost, and never
 *  whether the turn was worth it — a 200k turn that built a certified
 *  assembly is a good turn. */
function turnWeight(tokens: number): { className: string; label: string } {
  if (tokens < 40_000) return { className: 'text-emerald-500', label: 'light turn' }
  if (tokens < 120_000) return { className: 'text-caution', label: 'moderate turn' }
  return { className: 'text-red-500', label: 'heavy turn' }
}

/** The model drop-down in the board's header: just the models available
 *  (Varun 2026-11-13). Picking one saves it and restarts the agent on it;
 *  a failure lands on the board in words. */
function ModelPicker({
  models,
  current,
}: {
  models: { value: string; label: string }[]
  current: string | null
}) {
  const [switching, setSwitching] = useState(false)
  const pick = async (next: string) => {
    if (!next || next === current) return
    setSwitching(true)
    const failure = await switchAgentModel(next)
    setSwitching(false)
    if (failure) useBlackboardStore.getState().addLine(failure, 'system')
  }
  return (
    <select name="model"
      aria-label="Model"
      value={current ?? ''}
      disabled={switching}
      onChange={(e) => void pick(e.target.value)}
      className="cad-focus h-6 shrink-0 cursor-pointer rounded-md border border-border/60 bg-transparent px-1 text-[11px] text-muted-foreground hover:bg-accent disabled:opacity-60"
      title={switching ? 'Switching the model…' : 'Model'}
    >
      {!current && <option value="">default</option>}
      {models.map((m) => (
        <option key={m.value} value={m.value}>
          {m.label}
        </option>
      ))}
    </select>
  )
}

/** The approval requests the agent is waiting on (cards/ApprovalCard.tsx).
 *  Its own component so a poll re-renders the cards, not the whole board. */
function LiveApprovals() {
  const board = useApprovals((s) => s.board)
  return (
    <ApprovalStack board={board} onDecide={approvals.decide} onDismiss={approvals.dismiss} onSeen={approvals.seen} />
  )
}

/**
 * `docked`: the Blackboard as a full-height column on the right of the
 * viewport (Varun 2026-11-13: "I like it be docked to the right side"). The
 * conversation fills the column; floating, its height follows the agent's
 * attention instead.
 */
export function Blackboard({ docked = false }: { docked?: boolean } = {}) {
  const lines = useBlackboardStore((s) => s.lines)
  const isProcessing = useBlackboardStore((s) => s.isProcessing)
  const isPanelOpen = useBlackboardStore((s) => s.isPanelOpen)
  const togglePanel = useBlackboardStore((s) => s.togglePanel)
  const clearBoard = useBlackboardStore((s) => s.clearBoard)
  const editLine = useBlackboardStore((s) => s.editLine)
  const deleteLine = useBlackboardStore((s) => s.deleteLine)
  const addLine = useBlackboardStore((s) => s.addLine)
  const agentAttention = useBlackboardStore((s) => s.agentAttention)
  const streamingLineId = useBlackboardStore((s) => s.streamingLineId)
  // Starter prompts from the part's own history (lib/suggestions).
  const { chapters: history, documents: historyDocs } = useChapters()
  const starters = useMemo(() => suggestPrompts(history, historyDocs), [history, historyDocs])

  // Live ACP session stats (Feature B) — display-only, driven by
  // `lib/acp-blackboard.ts`'s wiring of the shared `AcpClient`. See
  // `stores/acp-session-store.ts` for the honesty rules (no cost figure,
  // session-scoped counts, "default" never printed as a model name).
  const acpModel = useAcpSessionStore((s) => s.model)
  const acpTurns = useAcpSessionStore((s) => s.turns)
  const acpProvider = useAcpSessionStore((s) => s.provider)
  const acpTokens = useAcpSessionStore((s) => s.tokensUsed)
  const acpLastTurnTokens = useAcpSessionStore((s) => s.lastTurnTokens)
  const acpLive = useAcpSessionStore((s) => s.live)
  const configured = useAgentUiStore((s) => s.configured)
  const openSettings = useAgentUiStore((s) => s.openSettings)
  // A running session names what is really running; before one starts,
  // the chip names what is saved.
  const chipProvider = acpLive ? acpProvider : (configured?.provider ?? null)
  const chipModel = acpLive ? acpModel : (configured?.model ?? null)
  const chip = agentChip({ provider: chipProvider, model: chipModel, live: acpLive })
  const vendorLabel = agentChip({ provider: chipProvider, model: null, live: acpLive }).label
  // The drop-down switches the SAVED choice, so it needs one saved.
  const models = configured ? modelOptions(chipProvider, chipModel) : null


  // ── Checkpoint sections ─────────────────────────────────────────────
  //
  // `GET /api/timeline/checkpoints` is the authoritative list of named
  // design-intent checkpoints (`CheckpointSummary` in
  // `roshera-backend/api-server/src/handlers/timeline.rs`) — the same
  // record `timeline_checkpoint(...)` mints and the Timeline strip's ◈
  // button posts to. The Blackboard fetches it independently (mirroring
  // `Timeline.tsx`'s own direct-fetch pattern) rather than reading it off
  // a shared store, since none exists yet for timeline data. Wire
  // `timestamp` (ISO 8601) is converted to epoch ms once here, at the
  // fetch boundary, so `blackboard-groups.ts` only ever deals in numbers.
  const wsStatus = useWSStore((s) => s.status)
  const [checkpoints, setCheckpoints] = useState<CheckpointMarker[]>([])

  const fetchCheckpoints = useCallback(async () => {
    try {
      const resp = await fetch('/api/timeline/checkpoints')
      if (!resp.ok) return
      const data = (await resp.json()) as Array<{
        id: string
        name: string
        timestamp: string
      }>
      if (!Array.isArray(data)) return
      const marks: CheckpointMarker[] = data
        .map((c) => ({ id: c.id, name: c.name, createdAt: new Date(c.timestamp).getTime() }))
        .filter((c) => !isNaN(c.createdAt))
      setCheckpoints(marks)
    } catch {
      // Backend not running — the board still renders as one unlabelled
      // section rather than failing to load.
    }
  }, [])

  // Checkpoints belong to a DOCUMENT: refetch on (re)connect AND on every
  // confirmed document switch (`epoch`), exactly as Timeline.tsx does — a
  // fetch on connect alone kept the previous document's checkpoints as empty
  // section headers on a brand-new document.
  const documentEpoch = useDocumentStore((s) => s.epoch)
  useEffect(() => {
    if (wsStatus === 'connected') {
      // eslint-disable-next-line react-hooks/set-state-in-effect
      fetchCheckpoints()
    }
  }, [wsStatus, fetchCheckpoints, documentEpoch])

  // Sections group lines under the checkpoint that was open when each was
  // written; within a section, consecutive machine-authored "Created …"
  // lines still collapse into one compact step strip (`BuildStepStrip.tsx`)
  // so a bolt circle of bores reads as one row of marks, not one paragraph
  // per hole. Agent prose and user lines are never candidates — see
  // `groupBlackboardLines`'s doc.
  const sections = useMemo(
    () => groupBlackboardByCheckpoint(lines, checkpoints),
    [lines, checkpoints],
  )

  // ── Composer state ──────────────────────────────────────────────────
  //
  // The composer is the ACT of asking; the notebook is the RECORD of having
  // asked. Its draft lives outside the document (a draft is not a line),
  // persisted so an accidental blur, panel toggle, or reload never eats a
  // half-written prompt — see `lib/blackboard-composer.ts`.
  const [draft, setDraft] = useState(() => loadDraft())
  // History browse position: null = not browsing. ArrowUp from an empty
  // composer recalls what you last asked; ArrowDown walks back forward.
  const [histIdx, setHistIdx] = useState<number | null>(null)
  const historyRef = useRef<string[]>(loadPromptHistory())
  const scrollRef = useRef<HTMLDivElement>(null)
  const pendingPermissions = useAcpPermissionStore((s) => s.pending)
  const inputRef = useRef<HTMLTextAreaElement>(null)

  // A row's "Ask why" / a question's "Ask a question back" (round B3): the
  // words go in the box, nothing is sent; the cursor waits at their end.
  useEffect(() => {
    const onText = (e: Event) => {
      const text = (e as CustomEvent<string>).detail
      if (typeof text !== 'string' || text.length === 0) return
      setDraft((d) => {
        const next = withComposerText(d, text)
        saveDraft(next)
        return next
      })
      setHistIdx(null)
      window.requestAnimationFrame(() => {
        const el = inputRef.current
        if (!el) return
        el.focus()
        el.setSelectionRange(el.value.length, el.value.length)
      })
    }
    window.addEventListener(COMPOSER_TEXT_EVENT, onText)
    return () => window.removeEventListener(COMPOSER_TEXT_EVENT, onText)
  }, [])

  // Approval requests: the agent asked to change a value and the policy is
  // holding it for a person. Polled while the board is open (see
  // stores/approvals-store.ts for why a poll); the header counts what waits
  // on you, so a request is seen however far the board is scrolled.
  useApprovalPolling(isPanelOpen)
  const approvalsWaiting = useApprovals((s) => awaitingCount(s.board))
  const approvalCards = useApprovals((s) => s.board.cards.length)
  const approvalsRef = useRef<HTMLDivElement>(null)
  const showApprovals = useCallback(() => {
    const box = approvalsRef.current
    if (!box) return
    const target = box.querySelector<HTMLElement>('[data-approval-open]') ?? box
    target.scrollIntoView({ block: 'start' })
    target.focus({ preventScroll: true })
  }, [])

  // Autosize the composer to its content (recall can change the value
  // without an input event, so this tracks `draft`, not keystrokes). The
  // cap matches the `max-h-40` on the textarea.
  useEffect(() => {
    const el = inputRef.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`
  }, [draft])

  // The dispatch queue, made visible. The transport serializes prompts
  // (one at a time — `ai-client.ts`'s `turnQueue`); the head entry is the
  // turn in flight (already signalled on the agent's own line), so only
  // the WAITING tail renders here. If the system makes you wait, it owes
  // you the queue.
  const waiting = waitingTurns(useTurnQueue())

  // What the person has selected travels with the message
  // (`lib/selection-attachment.ts`): chips on the composer, each removable
  // for this ask, and on send one fenced block the agent can act on.
  const selectionChips = useSelectionChips(isPanelOpen)
  const { attachment: selectionAttachment, reset: resetSelectionChips } = selectionChips

  // Images and PDF drawings the person attached (`lib/prompt-attachments.ts`):
  // by the paperclip, by dropping files on the composer, or by pasting a
  // screenshot. Each is prepared as soon as it lands (a PDF renders page by
  // page, its chip saying so); the message waits for them. Anything that
  // cannot be sent -- a refused file, or a message over a limit -- holds the
  // Send button with the reason in words, naming the file: never a silent
  // drop, never a half-sent turn.
  const {
    items: attachedItems,
    add: addAttachments,
    remove: removeAttachment,
    reset: resetAttachments,
    preparing: attachmentsPreparing,
    ready: attachmentsReady,
    refused: attachmentRefused,
  } = useComposerAttachments()
  const fileInputRef = useRef<HTMLInputElement>(null)
  const [dropping, setDropping] = useState(false)
  // Send was pressed while a file was still being prepared: send the moment
  // the last one is ready.
  const [sendWhenReady, setSendWhenReady] = useState(false)
  const limitRefusal = useMemo(
    () => checkPromptLimits(attachSelection(draft.trim(), selectionAttachment), attachmentsReady),
    [draft, selectionAttachment, attachmentsReady],
  )
  const blockedReason = attachmentRefused?.refusal ?? limitRefusal?.message ?? null

  /**
   * ATTENTION-FOLLOWING SPLIT
   * -------------------------
   * The body's height follows what the agent is doing: expand while it
   * writes/reasons, collapse to a strip (last line visible) the moment it is
   * executing geometry so the viewport takes the space. A user drag on the
   * top grip OVERRIDES the attention state and sticks until released
   * (double-click the grip, or the "auto" chip). Pure presentation — the
   * viewport is driven by ws-bridge/scene-store and updates when the kernel
   * confirms, never gated by anything this panel does.
   */
  const [overrideHeight, setOverrideHeight] = useState<number | null>(null)
  const [dragging, setDragging] = useState(false)
  const dragRef = useRef<{ pointerId: number; startY: number; startHeight: number } | null>(null)

  const attentionMaxHeight =
    agentAttention === 'writing'
      ? '62vh'
      : agentAttention === 'geometry'
        ? '5.25rem'
        : '42vh'

  const startDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const body = scrollRef.current
    if (!body) return
    e.preventDefault()
    e.currentTarget.setPointerCapture(e.pointerId)
    dragRef.current = {
      pointerId: e.pointerId,
      startY: e.clientY,
      startHeight: body.getBoundingClientRect().height,
    }
    setDragging(true)
  }, [])

  const moveDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    // Panel is bottom-anchored: dragging the top edge up grows the body.
    const next = drag.startHeight + (drag.startY - e.clientY)
    const max = Math.round(window.innerHeight * 0.8)
    setOverrideHeight(Math.min(Math.max(next, 72), max))
  }, [])

  const endDrag = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.pointerId !== e.pointerId) return
    dragRef.current = null
    // The override STICKS after the pointer lifts — attention-following
    // resumes only when the user releases it explicitly.
    setDragging(false)
  }, [])

  const releaseOverride = useCallback(() => {
    dragRef.current = null
    setDragging(false)
    setOverrideHeight(null)
  }, [])

  // TAIL FOLLOWING (`lib/blackboard-scroll.ts`). The board scrolls to the
  // newest content — new lines, streamed text growing the last line, height
  // changes — ONLY while the reader is at the tail. Scrolling up to read a
  // certificate pins the view there; the next "Created …" echo no longer
  // throws the reader off it. "Jump to latest" (above the composer) and
  // sending a prompt resume following. A ref, not state, decides: the
  // scroll handler fires on every frame of a scroll and must not re-render
  // the board; `awayFromTail` is state only for the button's visibility.
  const followTailRef = useRef(true)
  const [awayFromTail, setAwayFromTail] = useState(false)

  const onBodyScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    const at = isAtTail(el)
    followTailRef.current = at
    setAwayFromTail(!at)
  }, [])

  const jumpToLatest = useCallback(() => {
    followTailRef.current = true
    setAwayFromTail(false)
    const el = scrollRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [])

  useEffect(() => {
    const el = scrollRef.current
    if (el && followTailRef.current) el.scrollTop = el.scrollHeight
  }, [lines, agentAttention, overrideHeight, isProcessing, approvalCards])

  // Every turn's header (`lib/blackboard-turns.ts`): its counts and the
  // kernel's answer to it (`lib/turn-evidence.ts`), computed over the WHOLE
  // notebook rather than per checkpoint section -- the agent declares
  // checkpoints mid-turn, and a turn's verdict covers every line of it,
  // whichever section that line sits in. The streaming line is passed so a
  // turn still in flight is not called "not checked" before its certificate
  // had the chance to arrive.
  const turns = useMemo(
    () => turnsByFirstLine(lines, streamingLineId, isProcessing),
    [lines, streamingLineId, isProcessing],
  )

  useEffect(() => {
    if (isPanelOpen) {
      setTimeout(() => inputRef.current?.focus(), 100)
    }
  }, [isPanelOpen])

  const handleSubmit = useCallback(
    (e?: React.FormEvent) => {
      e?.preventDefault()
      const text = draft.trim()
      // No `isProcessing` guard: the transport queues serially and the
      // queue is VISIBLE (the strip above the composer), so a prompt sent
      // mid-turn is accepted and shown waiting — never silently refused.
      // Attachments alone are a message too ("this drawing").
      if (!text && attachedItems.length === 0) return
      // A file still rendering: the message waits for it, visibly.
      if (attachmentsPreparing) {
        setSendWhenReady(true)
        return
      }
      setSendWhenReady(false)
      // A refused file or a limit crossed: the notice above the box says
      // which file and by how much; nothing is sent until it is removed.
      if (blockedReason !== null) return
      const nextHistory = pushPromptHistory(historyRef.current, text)
      historyRef.current = nextHistory
      savePromptHistory(nextHistory)
      setDraft('')
      saveDraft('')
      setHistIdx(null)
      // Routes to the agent via the existing ai-client path (wrapped for
      // queue visibility); the user's line lands in the notebook
      // immediately, the reply as an editable line — never a chat bubble.
      // Asking is a return to the conversation's tail: follow it again.
      jumpToLatest()
      // The selection the chips show rides along; history above keeps
      // only the words, so a recalled prompt never carries a stale block.
      const withSelection = attachSelection(text, selectionAttachment)
      resetSelectionChips()
      // The images go to the agent as image blocks after the words; the
      // notebook keeps their names, page counts and small thumbnails.
      const files = attachmentsReady
      resetAttachments()
      void sendPrompt(withSelection, (prompt) => processBlackboardMessage(prompt, files))
    },
    [
      draft,
      jumpToLatest,
      selectionAttachment,
      resetSelectionChips,
      attachedItems,
      attachmentsPreparing,
      attachmentsReady,
      blockedReason,
      resetAttachments,
      setSendWhenReady,
    ],
  )

  // The last file finished preparing after Send was pressed: send now (or,
  // if it was refused, stop waiting and let the notice say why). The
  // preparation is outside React (file reads, pdf.js renders); its end is
  // the event this answers.
  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect
    if (sendWhenReady && !attachmentsPreparing) handleSubmit()
  }, [sendWhenReady, attachmentsPreparing, handleSubmit])

  const attachFiles = useCallback(
    (files: readonly File[]) => {
      if (files.length === 0) return
      addAttachments(files)
      inputRef.current?.focus()
    },
    [addAttachments],
  )

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.key === 'Enter' && !e.shiftKey) {
        // Enter sends; Shift+Enter falls through to the textarea's native
        // newline — multi-line input without fighting Enter-to-send.
        e.preventDefault()
        handleSubmit()
        return
      }
      if (e.key === 'ArrowUp') {
        const h = historyRef.current
        // Recall only from an empty composer (or while already browsing) —
        // never clobber text being edited just because the caret moved up.
        if (h.length === 0 || (histIdx === null && draft.trim() !== '')) return
        e.preventDefault()
        const idx = histIdx === null ? h.length - 1 : Math.max(0, histIdx - 1)
        setHistIdx(idx)
        setDraft(h[idx])
        return
      }
      if (e.key === 'ArrowDown' && histIdx !== null) {
        e.preventDefault()
        const h = historyRef.current
        const idx = histIdx + 1
        if (idx >= h.length) {
          setHistIdx(null)
          setDraft('')
        } else {
          setHistIdx(idx)
          setDraft(h[idx])
        }
      }
    },
    [handleSubmit, histIdx, draft],
  )

  // The last thing said, for the collapsed stub. A label that only ever reads
  // "Blackboard" tells the human nothing about whether the agent answered.
  const lastLine = lines.length > 0 ? messageText(lines[lines.length - 1]?.text ?? '').trim() : undefined

  // Collapsed state — a stub row inside the rail, not a tab on the canvas.
  //
  // This has been a navy orb over the model, then an edge-docked tab against
  // the tree rail. Both existed because the Blackboard floated and needed
  // somewhere to hide. It does not float any more: the rail is its home, so
  // collapsed simply means the rail is narrow and the board is one line of it.
  if (!isPanelOpen) {
    return (
      <button
        onClick={togglePanel}
        className="pointer-events-auto flex max-w-[34rem] items-center gap-2 self-start rounded-full border border-border bg-card/95 px-3 py-1.5 text-left transition-colors hover:bg-accent"
        aria-label="Open Blackboard"
        title="Blackboard — the conversation with the agent"
      >
        <NotebookPen size={13} className="shrink-0 text-muted-foreground" aria-hidden />
        <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
          {lastLine ?? 'Blackboard'}
        </span>
      </button>
    )
  }

  return (
    // DOCKED in the right rail. This was an 800px slab floating over the
    // model — the one thing the human's job depends on looking at — and it
    // had already been moved once to stop it covering the tree, which is the
    // shape of a panel that has no home rather than a panel in the wrong
    // place. It has a home now: left rail is the structure of the MODEL,
    // right rail is the structure of the DIALOGUE, and the viewport is an
    // unobstructed bench between them.
    //
    // The trade is width for height. A full-height column at 560px carries
    // the same prose at a better measure than 800px ever did lying down, so
    // the board loses a third of its width and gains capacity.
    // pointer-events-auto: the slot around this is pass-through so the model
    // stays orbitable everywhere the panel is not.
    <div
      className={cn(
        'pointer-events-auto flex min-h-0 w-full flex-col overflow-hidden border border-border bg-card/95',
        docked ? 'h-full rounded-xl shadow-md' : 'max-h-full max-w-[26rem] rounded-2xl shadow-lg',
      )}
    >
      {/* Resize grip — a drag here overrides the attention-following split
          and STICKS until released (double-click, or the "auto" chip).
          Docked, the board is full height: nothing to size, no grip. */}
      {!docked && (
      <div
        className="flex h-2.5 shrink-0 cursor-ns-resize items-center justify-center touch-none hover:bg-accent"
        onPointerDown={startDrag}
        onPointerMove={moveDrag}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
        onDoubleClick={releaseOverride}
        title="Drag to size the board; it otherwise follows the agent's attention. Double-click to release."
      >
        <GripHorizontal size={11} className="text-muted-foreground/40" />
      </div>
      )}
      {/* Header */}
      {/* Hug, do not bookend. This header bookended its title against its own
          controls, which measured an 18px seam in a narrow rail and a 414px
          hole once the panel floated at 52rem. The rule is the one Agent Eye's
          header settled on: bookend app-level BARS, where end-anchoring spans
          real working space; a panel header is one unit and reads as one.
          Trailing space after the last button is row slack, not a void. */}
      <div className="flex h-10 shrink-0 items-center gap-3 border-b border-border px-3">
        <div className="flex min-w-0 items-center gap-2">
          <span className="shrink-0 text-[12.5px] font-semibold">Blackboard</span>
          <ApprovalCountBadge count={approvalsWaiting} onShow={showApprovals} />
          {/* Attention state, legible without reading the board. */}
          {agentAttention === 'writing' && (
            <span className="flex shrink-0 items-center gap-1 text-[11px] text-primary/90">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-primary" />
              writing
            </span>
          )}
          {agentAttention === 'geometry' && (
            <span className="flex shrink-0 items-center gap-1 text-[11px] text-caution">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-caution-wash" />
              executing — viewport has focus
            </span>
          )}
          {/* Live ACP session stats: model · turns · tokens, all
              session-scoped (reset when the stream drops — never a
              cumulative total), plus a live/idle dot. No session yet
              (or a dropped one) reads as "—", never a fabricated model
              name — see acp-session-store.ts's doc for why. */}
          {/* min-w-0 + wrap, not shrink-0 + nowrap. Adding the context meter
              pushed this row 33px past the panel at the working width, because
              a non-shrinking nowrap row cannot yield — it just leaves. The
              session facts are peers, so they wrap onto a second line rather
              than one of them being silently cut. */}
          {/* One line at the board's working width: live dot, vendor mark and
              a SHORT model name. The full model id, turns and token totals sit
              in the tooltip — they wrapped this header into a three-line block
              once the board stopped spanning the viewport. */}
          {/* The agent chip: which AI drives the agent, and the way into its
              setup (Varun 2026-11-13: setup moves out of the way, reached
              from a chip). Live dot, vendor mark, "Claude · Sonnet" and a
              caret; the full model id, turns and tokens stay in the
              tooltip. With nothing saved it reads "Set up AI". */}
          <button
            type="button"
            onClick={openSettings}
            className={cn(
              'flex min-w-0 items-center gap-1.5 rounded-md px-1.5 py-0.5 text-[11px] transition-colors hover:bg-accent',
              chip.state === 'setup' ? 'text-caution' : 'text-muted-foreground',
            )}
            aria-label={`AI setup — ${chip.label}`}
            title={
              acpLive
                ? `${acpModel ?? 'agent'} \u00b7 ${acpTurns} turn${acpTurns === 1 ? '' : 's'} \u00b7 ` +
                  `${acpLastTurnTokens !== null ? `${formatContextUsage(acpLastTurnTokens)} this turn (${turnWeight(acpLastTurnTokens).label}) \u00b7 ` : ''}` +
                  `${formatContextUsage(acpTokens ?? 0)} session. ${TOKENS_TITLE}`
                : 'No agent session'
            }
          >
            <span
              className={cn(
                'h-1.5 w-1.5 shrink-0 rounded-full',
                acpLive
                  ? 'animate-pulse bg-emerald-400'
                  : chip.state === 'setup'
                    ? 'bg-caution-wash'
                    : 'bg-muted-foreground/30',
              )}
            />
            {chipProvider && (
              <VendorMark
                providerId={chipProvider}
                displayName={chipProvider}
                className="h-3 w-3 shrink-0"
              />
            )}
            <span className="truncate">{models ? vendorLabel : chip.label}</span>
            {!models && <ChevronDown size={11} className="shrink-0 opacity-60" aria-hidden />}
          </button>
          {/* The model, as a drop-down of just the models available (Varun
              2026-11-13). Picking one saves it and restarts the agent on it. */}
          {models && <ModelPicker models={models} current={chipModel} />}
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          {overrideHeight !== null && (
            <button
              onClick={releaseOverride}
              className="cad-icon-btn h-6 px-1.5 font-mono text-[11px] uppercase tracking-wide"
              title="Release the manual size — follow the agent's attention again"
              aria-label="Release manual size"
            >
              auto
            </button>
          )}
          <button
            onClick={() => addLine('', 'user')}
            className="cad-icon-btn h-6 w-6"
            title="Add line"
            aria-label="Add line"
          >
            <Plus size={13} />
          </button>
          <button
            onClick={clearBoard}
            className="cad-icon-btn h-6 w-6"
            title="Clear board"
            aria-label="Clear board"
          >
            <Trash2 size={12} />
          </button>
          <button
            onClick={togglePanel}
            className="cad-icon-btn h-6 w-6"
            title="Minimize"
            aria-label="Minimize Blackboard"
          >
            <ChevronDown size={14} />
          </button>
        </div>
      </div>

      {/* Document of editable lines. Height follows the agent's attention
          (or the user's sticky drag override); the transition is suppressed
          while dragging so the grip tracks the pointer exactly. */}
      <div
        ref={scrollRef}
        onScroll={onBodyScroll}
        // Prose stays in the app's reading face (Varun 2026-11-27: the
        // mechanical lettering over whole paragraphs could not be read "in
        // 1 go"). The mechanical face is for the cards -- certificate rows,
        // readouts, chips -- where it marks kernel output (card-chrome).
        className="flex-1 overflow-y-auto min-h-0 scrollbar-thin"
        style={
          docked
            ? undefined
            : overrideHeight !== null
            ? { height: `${overrideHeight}px`, maxHeight: '80vh' }
            : {
                maxHeight: attentionMaxHeight,
                transition: dragging
                  ? undefined
                  : 'max-height 380ms cubic-bezier(0.4, 0, 0.2, 1)',
              }
        }
      >
        <div className="py-2">
          {/* EMPTY NOTEBOOK — the common case today. Instead of a blank
              region (or one unlabelled section of nothing), say what this
              panel IS and teach the marker vocabulary the reader is about
              to meet — shape = author, colour = verdict — so the first
              real line is legible on sight (time-to-recognition, not a
              manual). Disappears the moment any line exists. */}
          {lines.length === 0 && !isProcessing && (
            <div className="px-4 py-3 text-xs leading-relaxed">
              <p className="font-medium text-foreground/85">
                An engineering notebook, not a chat.
              </p>
              <p className="mt-0.5 max-w-[60ch] text-muted-foreground/70">
                Ask below — your question, the agent&apos;s reasoning, each
                step of the work and the checks on the part all land here as
                lines, grouped under named checkpoints.
              </p>
              <div className="mt-3 grid gap-1.5 text-[11px] text-muted-foreground/70">
                <div className="flex items-center gap-2">
                  <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-accent">
                    <Bot size={10} className="text-foreground" />
                  </span>
                  <span>the agent — reasoning and the work it did</span>
                </div>
                {/* Drawn exactly like a real user line — indented, medium
                    weight, in its own shrink-wrapped container. The legend
                    teaches the position and surface channels by USING them,
                    not by describing them (see `BlackboardLine.tsx`'s
                    authorship comment). */}
                <div className="ml-6 flex items-center gap-2 font-medium">
                  <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-primary/20">
                    <User size={10} className="text-primary" />
                  </span>
                  <span className="w-fit max-w-full rounded-lg border border-primary/25 bg-primary/[0.06] px-2.5 py-1.5">
                    you — boxed and indented, sent from the composer below
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-muted-foreground/20">
                    <Wrench size={9} className="text-muted-foreground" />
                  </span>
                  <span>the checks and the build steps, written by the app, never editable</span>
                </div>
                {/* A tool call, drawn as the chip row it really renders as. */}
                <div className="flex items-center gap-2">
                  <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-full bg-muted-foreground/20">
                    <Wrench size={9} className="text-muted-foreground" />
                  </span>
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="font-mono text-[11px] text-foreground/85">tool calls</span>
                    <span className="inline-flex items-center gap-1 rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-[2px] text-[11px] leading-none text-emerald-800 dark:text-emerald-300">
                      <Check size={10} /> done
                    </span>
                    <span>— one row each, result on a click</span>
                  </span>
                </div>
                {/* The turn's verdict, drawn as it really renders
                    (`TurnEvidenceStrip.tsx`, in `TurnHeader.tsx`): every turn
                    that built or checked geometry opens with it. */}
                <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1 border-l-2 border-l-emerald-500/70 pl-2">
                  <ShieldCheck size={11} className="shrink-0" aria-hidden />
                  <span>Check</span>
                  <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-300">
                    <Check size={10} /> sound
                  </span>
                  <span>— heads every turn that built or checked geometry; one built without a certificate says so</span>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1">
                  <span>marker colour is the verdict:</span>
                  <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                    <Check size={10} /> pass
                  </span>
                  <span className="inline-flex items-center gap-1 text-red-600 dark:text-red-400">
                    <X size={10} /> fail
                  </span>
                  <span className="inline-flex items-center gap-1 text-caution ">
                    <CircleSlash size={10} /> inconclusive
                  </span>
                </div>
              </div>
            </div>
          )}
          {sections.map((section, i) => (
            <BlackboardSection
              key={section.checkpoint?.id ?? `leading-${i}`}
              section={section}
              onCommit={editLine}
              onDelete={deleteLine}
              streamingLineId={streamingLineId}
              onCancel={cancelAcpTurn}
              turns={turns}
              // Earlier checkpoint sections open collapsed so a long
              // notebook lands the eye on CURRENT work, not on scrollback
              // — collapse is a click with a named header and a visible
              // line count, never a hover, so nothing is hidden (reduce
              // scrolling without hiding anything).
              defaultCollapsed={section.checkpoint !== null && i < sections.length - 1}
            />
          ))}

          {/* The agent is blocked on a human. These sit at the tail of the
              transcript because that is where the turn actually stopped —
              hoisting them into chrome would separate the ask from the work
              that prompted it. */}
          {/* What the agent is doing, before its reply has a line to sit
              in (once it does, the status moves under the reply). */}
          {isProcessing && streamingLineId === null && (
            <div className="px-3">
              <TurnStatusLine />
            </div>
          )}

          {pendingPermissions.map((req) => (
            <div key={String(req.requestId)} className="px-3">
              <PermissionCard request={req} />
            </div>
          ))}

          {/* Changes the agent asked for and the policy holds for a person:
              at the tail with the other asks, newest first. */}
          <div ref={approvalsRef} tabIndex={-1} className="px-3 focus:outline-none">
            <LiveApprovals />
          </div>
        </div>
      </div>

      {/* COMPOSER — the act, kept apart from the record. Visually its own
          anchored region (raised tint + border), never a line of the
          transcript; what it sends still lands in the notebook as a normal
          line. Never disabled mid-turn: the transport queues serially and
          the strip below makes that queue visible. */}

      <div className="shrink-0 border-t border-border">
        {/* The reader scrolled up, so the board stopped following the tail.
            The way back is a visible, labelled control, not a guess. */}
        {awayFromTail && (
          <button
            type="button"
            onClick={jumpToLatest}
            className="cad-focus flex w-full items-center justify-center gap-1 border-b border-border py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <ChevronDown size={11} aria-hidden />
            Jump to latest
          </button>
        )}
        {/* Someone watching the render rather than the transcript still has
            to learn the agent stopped and is waiting on them. */}
        <PermissionStrip onFocus={jumpToLatest} />
        {/* QUEUE STRIP — prompts received but not yet dispatched. Dashed
            amber is the app's existing "not run yet" grammar (ClaimBadge's
            null state in cards/card-chrome.tsx) — waiting is a state, so
            it may have a colour; the full prompt text is readable in the
            chip itself, hover only widens truncation. */}
        {waiting.length > 0 && (
          <div
            role="status"
            className="flex flex-wrap items-center gap-1.5 border-b border-border px-3 py-1.5 text-[11px]"
          >
            <Clock size={10} className="shrink-0 text-caution" />
            <span className="shrink-0 font-medium text-caution ">
              {waiting.length} queued
            </span>
            <span className="shrink-0 text-muted-foreground/60">
              — sends after the current turn
            </span>
            {waiting.map((w) => (
              <span
                key={w.id}
                title={messageText(w.text)}
                className="max-w-[16rem] truncate rounded border border-dashed border-caution-border bg-caution-wash px-1.5 py-0.5 text-caution "
              >
                {messageText(w.text)}
              </span>
            ))}
          </div>
        )}
        {/* Starters (the mockup's suggestion chips), drawn from the part's
            history. A click fills the box -- it never sends by itself. */}
        {!draft.trim() && !isProcessing && attachedItems.length === 0 && (
          <div className="flex flex-wrap gap-1 px-2 pt-2">
            {starters.map((s) => (
              <button
                key={s}
                type="button"
                onClick={() => {
                  setDraft(s)
                  saveDraft(s)
                  inputRef.current?.focus()
                }}
                className="cad-focus rounded-full border border-border bg-card px-2 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              >
                {s}
              </button>
            ))}
          </div>
        )}
        {/* The composer as one card (the mockup): the message, then a row
            with the keys and Send. */}
        <form
          onSubmit={handleSubmit}
          // Files dropped anywhere on the composer card are attached.
          onDragOver={(e) => {
            if (!e.dataTransfer.types.includes('Files')) return
            e.preventDefault()
            e.dataTransfer.dropEffect = 'copy'
            setDropping(true)
          }}
          onDragLeave={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropping(false)
          }}
          onDrop={(e) => {
            if (!e.dataTransfer.types.includes('Files')) return
            e.preventDefault()
            setDropping(false)
            attachFiles([...e.dataTransfer.files])
          }}
          className={cn(
            'm-2 flex flex-col rounded-lg border bg-card focus-within:border-ring',
            dropping ? 'border-dashed border-primary bg-primary/[0.04]' : 'border-border',
          )}
        >
          {/* The selection this message carries (the design's chip row). */}
          <ComposerSelectionChips chips={selectionChips} />
          {/* The files this message carries: a picture, the name, a PDF's
              pages, and what each is doing. */}
          <ComposerAttachmentChips items={attachedItems} onRemove={removeAttachment} />
          {dropping && (
            <div className="px-2.5 pt-1.5 text-[11px] text-primary">
              Drop to attach — PNG, JPEG, WebP, GIF or PDF
            </div>
          )}
          {/* Why this message cannot go yet, naming the file: Send stays
              held until it is removed. */}
          {blockedReason !== null && (
            <div role="alert" className="flex items-start gap-1.5 px-2.5 pt-1.5 text-[11px] leading-snug text-red-600 dark:text-red-400">
              <AlertTriangle size={11} className="mt-px shrink-0" aria-hidden />
              <span>{blockedReason}</span>
            </div>
          )}
          {sendWhenReady && blockedReason === null && (
            <div role="status" className="flex items-center gap-1.5 px-2.5 pt-1.5 text-[11px] text-muted-foreground">
              <span>Sends when the attachments are ready.</span>
              <button
                type="button"
                onClick={() => setSendWhenReady(false)}
                className="cad-focus rounded px-1 text-foreground underline-offset-2 hover:underline"
              >
                Don&apos;t send yet
              </button>
            </div>
          )}
          <textarea name="message-the-agent"
            ref={inputRef}
            value={draft}
            rows={2}
            onChange={(e) => {
              setDraft(e.target.value)
              // Persist on every keystroke — the draft survives blur, panel
              // toggle, and reload; it is not a line until sent.
              saveDraft(e.target.value)
              setHistIdx(null)
            }}
            // A pasted screenshot (or a copied file) is attached; pasted
            // text stays text.
            onPaste={(e) => {
              const files = [...e.clipboardData.files]
              if (files.length === 0 || e.clipboardData.getData('text/plain') !== '') return
              e.preventDefault()
              attachFiles(files)
            }}
            onKeyDown={handleKeyDown}
            aria-label="Message the agent"
            placeholder={isProcessing ? 'The agent is working — a new message waits its turn…' : 'Ask the agent…'}
            spellCheck={false}
            className="max-h-40 min-h-12 resize-none overflow-y-auto bg-transparent px-2.5 pt-2 text-[12.5px] leading-relaxed text-foreground outline-none placeholder:text-muted-foreground/70 scrollbar-thin"
          />
          <div className="flex items-center gap-2 px-2 pb-1.5">
            {/* Attach images or PDF drawings for the agent to read. */}
            <input
              ref={fileInputRef}
              type="file"
              multiple
              accept={ACCEPTED_FILES}
              className="hidden"
              aria-hidden
              tabIndex={-1}
              onChange={(e) => {
                attachFiles([...(e.target.files ?? [])])
                // The same file can be chosen again after removing it.
                e.target.value = ''
              }}
            />
            <button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              className="-ml-0.5 inline-flex h-6 shrink-0 items-center gap-1 rounded border border-border px-1.5 text-[11px] font-medium text-foreground/85 hover:bg-muted hover:text-foreground focus-visible:outline focus-visible:outline-1 focus-visible:outline-ring"
              title="Attach images or PDF drawings for the agent to read — or drop them here, or paste a screenshot"
              aria-label="Attach images or PDF drawings"
            >
              <Paperclip size={13} strokeWidth={2} aria-hidden />
              Attach
            </button>
            <span className="truncate text-[11px] text-muted-foreground/80">Enter sends · Shift+Enter new line</span>
            <span className="flex-1" />
            {/* A visible, labelled send control. Disabled by an empty draft
                with nothing attached, or by a file that cannot be sent (the
                notice above says which) -- never by a turn in flight (that
                case queues, visibly). */}
            <Button
              type="submit"
              size="sm"
              disabled={(!draft.trim() && attachedItems.length === 0) || blockedReason !== null || sendWhenReady}
              className="h-7 shrink-0 gap-1 rounded-md px-2.5"
              title={blockedReason ?? (attachmentsPreparing ? 'Sends when the attachments are ready' : 'Send')}
              aria-label="Send prompt"
            >
              <Send size={12} />
              <span className="text-[11px]">{sendWhenReady ? 'Waiting…' : 'Send'}</span>
            </Button>
          </div>
        </form>
      </div>
    </div>
  )
}
