/**
 * The Target panel: what this part must be, and how far the build is (vault
 * spec 2026-12-07-part-graph-design.md, D7/D8; plan Task 11).
 *
 * - Every target node as a card: its id and name, what it is, its status at a
 *   glance (✓ verified, ✗ deviates with the measured value beside the
 *   nominal, ◌ not built, ◐ building, ⊘ waived by whom and why, ◇ not
 *   measured and why), and each measured check with how it was measured.
 * - Progress ("3 of 4 verified") and what is ready to build next.
 * - "Approve target": available when the target certificate is fully defined;
 *   otherwise it says in words what is still free. It sends the hash of the
 *   target on screen, so the approval names exactly what was reviewed.
 * - "Waive…" per node, with the person's reason, required.
 *
 * Who may approve or waive is the server's call (a logged-in person, Cedar
 * `part_graph.cedar`); a refusal shows the server's reason and the rule.
 * Every change on screen says what changed. No kernel ids: no solid numbers,
 * no persistent ids, no part keys.
 *
 * Refreshes after an approve or a waive, and whenever `refreshKey` changes --
 * the host passes its history poll's latest step, so a geometry change or a
 * completed node re-reads the graph without a poll of its own.
 */
import { useCallback, useEffect, useRef, useState } from 'react'
import { X } from '@/components/ui/icons'
import { cn } from '@/lib/utils'
import { isCurrentScope, scopeToken } from '@/lib/document-scope'
import {
  approveBlockers,
  changeLines,
  checkWords,
  freedomCount,
  kindWords,
  nodeDetailWords,
  orderedNodes,
  progressWords,
  statusMark,
  type NodeView,
  type PartGraph,
  type Tone,
} from '@/lib/part-graph'
import {
  PartGraphError,
  approveTarget,
  fetchPartGraph,
  noTargetWords,
  waiveNode,
} from '@/lib/part-graph-api'

const TONE: Record<Tone, string> = {
  good: 'text-emerald-500',
  bad: 'text-red-500',
  warn: 'text-amber-600 dark:text-amber-400',
  idle: 'text-muted-foreground',
  busy: 'text-sky-500',
}

function messageOf(e: unknown): string {
  if (e instanceof PartGraphError) return e.message
  return e instanceof Error ? e.message : String(e)
}

type Notice = { tone: 'good' | 'bad'; lines: string[] }

function NodeCard({
  id,
  node,
  nodes,
  busy,
  waiving,
  onWaiveOpen,
  onWaiveCancel,
  onWaive,
}: {
  id: string
  node: NodeView
  nodes: Record<string, NodeView>
  busy: boolean
  waiving: boolean
  onWaiveOpen: () => void
  onWaiveCancel: () => void
  onWaive: (reason: string) => void
}) {
  const [reason, setReason] = useState('')
  const mark = statusMark(node.status)
  const canWaive = node.status.kind !== 'waived' && node.status.kind !== 'verified'
  const after = node.depends_on.filter((d) => nodes[d]?.status.kind !== 'verified')
  const detail = nodeDetailWords(node)
  return (
    <li className="rounded-md border border-border/60 px-2 py-1.5">
      <div className="flex items-baseline gap-1.5">
        <span aria-hidden className={cn('w-3 shrink-0 text-center text-[13px] leading-none', TONE[mark.tone])}>
          {mark.glyph}
        </span>
        <span className="shrink-0 font-mono text-[11px] text-muted-foreground">{id}</span>
        <span className="min-w-0 truncate font-medium" title={node.name}>
          {node.name}
        </span>
        <span className="ml-auto shrink-0 text-[11px] text-muted-foreground">{kindWords(node.kind)}</span>
      </div>
      <div className={cn('pl-[1.125rem] text-[11px] leading-snug', TONE[mark.tone])}>{mark.words}</div>
      {/* What the target says this node is: sizes with tolerances, where it
          sits, why it is there -- as a drawing would state it. */}
      <dl className="mt-0.5 space-y-px pl-[1.125rem] text-[11px] leading-snug text-foreground/80" aria-label={`${id} as the target states it`}>
        {detail.sizes.length > 0 && (
          <div className="flex gap-1">
            <dt className="shrink-0 text-muted-foreground">Size</dt>
            <dd className="min-w-0 font-mono">{detail.sizes.join(' · ')}</dd>
          </div>
        )}
        {detail.placement.length > 0 && (
          <div className="flex gap-1">
            <dt className="shrink-0 text-muted-foreground">At</dt>
            <dd className="min-w-0 font-mono">{detail.placement.join(' · ')}</dd>
          </div>
        )}
        {detail.intent && (
          <div className="flex gap-1">
            <dt className="shrink-0 text-muted-foreground">Why</dt>
            <dd className="min-w-0">
              {detail.intent} <span className="text-muted-foreground">({detail.source})</span>
            </dd>
          </div>
        )}
        {detail.callout && (
          <div className="flex gap-1">
            <dt className="shrink-0 text-muted-foreground">Drawing</dt>
            <dd className="min-w-0 font-mono">{detail.callout}</dd>
          </div>
        )}
      </dl>
      {node.checks.length > 0 && (
        <ul className="mt-0.5 space-y-px pl-[1.125rem] font-mono text-[11px]" aria-label={`${id} checks`}>
          {node.checks.map((c) => (
            <li key={c.check} className={c.within ? 'text-foreground/80' : 'text-red-500'} title={`Measured as ${c.how}`}>
              {checkWords(c)}
            </li>
          ))}
        </ul>
      )}
      {node.kind.kind === 'freeform' && node.kind.checks.length > 0 && (
        <div className="pl-[1.125rem] text-[11px] text-muted-foreground">Accepted by: {node.kind.checks.join(' · ')}</div>
      )}
      {after.length > 0 && (node.status.kind === 'planned' || node.status.kind === 'ready') && (
        <div className="pl-[1.125rem] text-[11px] text-muted-foreground">
          after {after.map((d) => `${d} ${nodes[d]?.name ?? ''}`.trim()).join(', ')}
        </div>
      )}
      {canWaive && !waiving && (
        <div className="mt-1 flex justify-end">
          <button
            type="button"
            disabled={busy}
            onClick={onWaiveOpen}
            className="cad-focus rounded border border-border px-2 py-0.5 text-[11px] hover:bg-accent/40 disabled:opacity-50"
            title={`Accept ${id} as it is, with your reason; the waiver is signed with your login`}
          >
            Waive…
          </button>
        </div>
      )}
      {waiving && (
        <form
          className="mt-1 flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault()
            if (reason.trim()) onWaive(reason)
          }}
        >
          <label className="text-[11px] text-muted-foreground" htmlFor={`waive-${id}`}>
            Why is {id} accepted as it is? (required)
          </label>
          <textarea
            id={`waive-${id}`}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            rows={2}
            required
            autoFocus
            className="cad-focus resize-none rounded border border-border bg-background/60 px-1.5 py-1 text-[12px]"
          />
          <div className="flex items-center justify-end gap-1.5">
            {!reason.trim() && <span className="mr-auto text-[11px] text-muted-foreground">Your reason is required</span>}
            <button
              type="button"
              onClick={() => {
                setReason('')
                onWaiveCancel()
              }}
              className="cad-focus rounded px-2 py-0.5 text-[11px] hover:bg-accent/40"
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={busy || !reason.trim()}
              className="cad-focus rounded border border-amber-500/60 px-2 py-0.5 text-[11px] text-amber-700 hover:bg-amber-500/10 disabled:opacity-50 dark:text-amber-400"
            >
              {busy ? 'Waiving…' : `Waive ${id}`}
            </button>
          </div>
        </form>
      )}
    </li>
  )
}

export default function TargetPanel({ refreshKey, onClose }: { refreshKey: string; onClose: () => void }) {
  const [graph, setGraph] = useState<PartGraph | null>(null)
  const [empty, setEmpty] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<Notice | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [waiving, setWaiving] = useState<string | null>(null)
  // The graph on screen, read by `load` to say what changed; a ref so a
  // reload does not depend on (and re-create with) every graph it shows.
  const shown = useRef<PartGraph | null>(null)

  const load = useCallback(async (cause: string | null) => {
    const scope = scopeToken()
    try {
      const g = await fetchPartGraph()
      if (!isCurrentScope(scope)) return
      const lines = changeLines(shown.current, g)
      shown.current = g
      setGraph(g)
      setEmpty(null)
      setError(null)
      if (lines.length > 0) setNotice({ tone: 'good', lines: cause ? [cause, ...lines] : lines })
      else if (cause) setNotice({ tone: 'good', lines: [cause] })
    } catch (e) {
      if (!isCurrentScope(scope)) return
      const none = noTargetWords(e)
      shown.current = null
      setGraph(null)
      if (none) {
        setEmpty(none)
        setError(null)
      } else {
        setEmpty(null)
        setError(messageOf(e))
      }
    }
  }, [])

  useEffect(() => {
    void load(null)
  }, [load, refreshKey])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && waiving === null) onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [onClose, waiving])

  const approve = useCallback(async () => {
    if (!graph) return
    setBusy('approve')
    setNotice(null)
    try {
      await approveTarget(graph.target_hash)
      await load('You approved the target as shown.')
    } catch (e) {
      setNotice({ tone: 'bad', lines: [`Not approved: ${messageOf(e)}`] })
      // A target amended while it was on screen: show what it is now.
      if (e instanceof PartGraphError && e.code === 'target_changed') await load(null)
    } finally {
      setBusy(null)
    }
  }, [graph, load])

  const waive = useCallback(
    async (id: string, reason: string) => {
      setBusy(id)
      setNotice(null)
      try {
        await waiveNode(id, reason)
        setWaiving(null)
        await load(null)
      } catch (e) {
        setNotice({ tone: 'bad', lines: [`${id} not waived: ${messageOf(e)}`] })
      } finally {
        setBusy(null)
      }
    },
    [load],
  )

  const blockers = graph ? approveBlockers(graph) : []
  const ready = graph ? graph.progress.ready.map((id) => `${id} ${graph.nodes[id]?.name ?? ''}`.trim()) : []

  return (
    <section
      role="dialog"
      aria-label="Target: what this part must be"
      className="pointer-events-auto fixed right-[calc(var(--bb-w,0px)+1.5rem)] top-14 z-40 flex max-h-[calc(100vh-11rem)] w-[360px] flex-col overflow-hidden rounded-lg border border-border/70 bg-card/90 text-[12px] shadow-md"
    >
      <header className="flex items-start gap-2 border-b border-border/60 px-3 py-1.5">
        <div className="min-w-0">
          <div className="text-[13px] font-semibold">Target</div>
          <div className="text-[11px] text-muted-foreground">
            {graph
              ? graph.complete
                ? `✓ complete · ${progressWords(graph.progress)}`
                : progressWords(graph.progress)
              : error || empty
                ? 'what this part must be'
                : 'Reading the target…'}
          </div>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close the target"
          className="cad-focus ml-auto grid h-6 w-6 shrink-0 place-items-center rounded-md hover:bg-accent/40"
        >
          <X size={14} />
        </button>
      </header>

      {notice && (
        <div
          role="status"
          className={cn(
            'space-y-px border-b px-3 py-1 text-[11px] leading-snug',
            notice.tone === 'good' ? 'border-emerald-500/30 text-foreground/90' : 'border-red-500/40 text-red-500',
          )}
        >
          {notice.lines.map((l) => (
            <div key={l}>{l}</div>
          ))}
        </div>
      )}

      {error ? (
        <div className="px-3 py-2 text-[11px] text-red-500">The target could not be read: {error}</div>
      ) : empty ? (
        <div className="px-3 py-2 text-[11px] text-muted-foreground">
          {empty} The agent declares one before it builds; it appears here for you to review and approve.
        </div>
      ) : graph ? (
        <>
          <div className="border-b border-border/60 px-3 py-1.5">
            {graph.approved ? (
              <div className="text-[11px] text-emerald-500">✓ Approved: the target as shown</div>
            ) : blockers.length === 0 ? (
              <div className="flex items-center gap-2">
                <span className="text-[11px] text-muted-foreground">Fully defined · not approved yet</span>
                <button
                  type="button"
                  onClick={() => void approve()}
                  disabled={busy !== null}
                  className="cad-focus ml-auto rounded-md border border-primary/60 px-2.5 py-0.5 text-[12px] hover:bg-primary/10 disabled:opacity-50"
                  title="Approve the target exactly as shown; your login signs it"
                >
                  {busy === 'approve' ? 'Approving…' : 'Approve target'}
                </button>
              </div>
            ) : (
              <div>
                <div className="flex items-center gap-2">
                  <span className="text-[11px] text-amber-600 dark:text-amber-400">
                    ✗ Not fully defined{freedomCount(graph) ? `: ${freedomCount(graph)}` : ''}
                  </span>
                  <button
                    type="button"
                    disabled
                    className="ml-auto rounded-md border border-border px-2.5 py-0.5 text-[12px] opacity-50"
                    title="Approval waits until every size and position is given"
                  >
                    Approve target
                  </button>
                </div>
                <ul className="mt-0.5 space-y-px text-[11px] text-muted-foreground">
                  {blockers.map((b) => (
                    <li key={b}>· {b}</li>
                  ))}
                </ul>
              </div>
            )}
            {ready.length > 0 && (
              <div className="mt-0.5 text-[11px] text-muted-foreground">Ready to build next: {ready.join(', ')}</div>
            )}
          </div>

          {(graph.unplanned.length > 0 || graph.todo.length > 0) && (
            <ul className="space-y-px border-b border-border/60 px-3 py-1 text-[11px]">
              {graph.unplanned.map((u) => (
                <li key={u} className="text-red-500">
                  ✗ {u}
                </li>
              ))}
              {graph.todo.map((t) => (
                <li key={t} className="text-amber-600 dark:text-amber-400">
                  ◇ {t}
                </li>
              ))}
            </ul>
          )}

          <ul className="min-h-0 flex-1 space-y-1 overflow-y-auto px-2 py-1.5" aria-label="Target nodes">
            {orderedNodes(graph.nodes).map(([id, node]) => (
              <NodeCard
                key={`${graph.target_hash}:${id}`}
                id={id}
                node={node}
                nodes={graph.nodes}
                busy={busy !== null}
                waiving={waiving === id}
                onWaiveOpen={() => setWaiving(id)}
                onWaiveCancel={() => setWaiving(null)}
                onWaive={(reason) => void waive(id, reason)}
              />
            ))}
          </ul>
        </>
      ) : null}
    </section>
  )
}
