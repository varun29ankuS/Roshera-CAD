import { useCallback, useEffect, useRef } from 'react'
import { RotateCcw } from '@/components/ui/icons'
import { ApprovalCountBadge, ApprovalStack } from '@/components/panels/cards/ApprovalCard'
import {
  awaitingCount,
  initialApprovals,
  parseApprovalList,
  postDecision,
  type ApprovalRequest,
  type Transport,
} from '@/lib/approvals'
import { createApprovalsStore } from '@/stores/approvals-store'

/**
 * APPROVAL CARD FIXTURES (#/blackboard-fixtures)
 * ==============================================
 * Every state of the Approval card, reached through the real path: the wire
 * JSON below is read by `parseApprovalList`, and each state is the reducer's
 * answer to the events that produce it live (lib/approvals.ts). Shapes are
 * the contract's; ids, values and times are illustrative.
 *
 * Nothing here talks to a server. The open request's buttons run the real
 * decision call against a transport that answers 503, so a click shows the
 * real failure path -- the reason in words, the buttons kept -- instead of a
 * faked approval.
 */

const NO_SERVER: Transport = async () =>
  new Response(
    JSON.stringify({
      success: false,
      error: 'fixtures page: no server is connected here',
      retryable: true,
      hint: 'On the live board this decision goes to POST /api/approvals/requests/{id}/decision.',
    }),
    { status: 503, headers: { 'Content-Type': 'application/json' } },
  )

const fixture = createApprovalsStore({ transport: NO_SERVER, base: '' })

const minutesAgo = (m: number) => new Date(Date.now() - m * 60_000).toISOString()

function request(over: Partial<ApprovalRequest> & { id: string; requested_at: string }): unknown {
  return {
    action: 'set_dimension',
    drawing_id: '3f2a1b9c-6d1e-4c8a-9b7f-2e5d0c4a7b11',
    dimension_id: 'D12',
    summary: 'Bore B1 Ø10 → Ø8 for the 8 mm dowel pin',
    change: { from: 10, to: 8, unit: 'mm' },
    requested_by: { agent: 'goose', user_id: 'admin' },
    state: 'pending',
    ...over,
  }
}

/** `GET /api/approvals/requests?state=pending`, as the contract shapes it. */
function pendingList(): unknown {
  return {
    requests: [
      request({ id: 'apr-1008', requested_at: minutesAgo(1), dimension_id: 'D4', summary: 'Flange thickness 18 → 16 mm to save mass', change: { from: 18, to: 16, unit: 'mm' } }),
      request({ id: 'apr-1007', requested_at: minutesAgo(3) }),
      request({ id: 'apr-1006', requested_at: minutesAgo(5), dimension_id: 'D7', summary: 'Pitch circle Ø125 → Ø120 to clear the gusset', change: { from: 'Ø125', to: 'Ø120', unit: 'mm' } }),
      request({ id: 'apr-1005', requested_at: minutesAgo(9), dimension_id: 'D2', summary: 'Overall length 140 → 136 mm', change: { from: 140, to: 136, unit: 'mm' } }),
      request({ id: 'apr-1004', requested_at: minutesAgo(12), dimension_id: 'D9', summary: 'Counterbore depth 6.5 → 6 mm', change: { from: 6.5, to: 6, unit: 'mm' } }),
      request({ id: 'apr-1003', requested_at: minutesAgo(31), action: 'suppress_dimension', dimension_id: 'D15', change: null, summary: 'Drop the duplicate width dimension on the side view' }),
      // Not a state in the contract: listed as unreadable, never guessed.
      request({ id: 'apr-1002', requested_at: minutesAgo(40), state: 'maybe' as ApprovalRequest['state'] }),
    ],
  }
}

/** Drive the fixture board through the events each state comes from live. */
async function seed(cancelled: () => boolean): Promise<void> {
  // The failure a person sees when the server cannot be reached: the real
  // decision call against a transport that throws, not a sentence written here.
  const unreachable = await postDecision(
    { transport: async () => { throw new TypeError('Failed to fetch') }, base: '' },
    'apr-1006',
    'approve',
    '',
  )
  if (cancelled()) return
  const list = parseApprovalList(pendingList())
  if (!list.ok) return
  const { dispatch } = fixture
  fixture.useStore.setState({ board: initialApprovals })
  dispatch({ type: 'polled', requests: list.requests, unreadable: list.unreadable })
  // Pressed, POST in flight: the pressed button holds the amber fill.
  dispatch({ type: 'sending', id: 'apr-1008', decision: 'approve', note: '' })
  // Failed: the reason in words, the buttons kept.
  dispatch({ type: 'sending', id: 'apr-1006', decision: 'approve', note: '' })
  dispatch({ type: 'decided', id: 'apr-1006', outcome: unreachable })
  // Approved and declined, by the person at this card.
  dispatch({ type: 'sending', id: 'apr-1005', decision: 'approve', note: '' })
  dispatch({ type: 'decided', id: 'apr-1005', outcome: { ok: true, state: 'approved', approvalId: 'b7d0c2e4-1f3a-4e5b-8c6d-7a9e0f1b2c3d' } })
  dispatch({ type: 'sending', id: 'apr-1004', decision: 'decline', note: 'Keep 6.5: the M8 head needs it' })
  dispatch({ type: 'decided', id: 'apr-1004', outcome: { ok: true, state: 'declined', approvalId: null } })
  // Lapsed while nobody answered: it leaves the pending list, is looked up,
  // and closes with what the server says.
  const lapsed = list.requests.find((r) => r.id === 'apr-1003')
  dispatch({ type: 'polled', requests: list.requests.filter((r) => r !== lapsed), unreadable: list.unreadable })
  if (lapsed) dispatch({ type: 'checked', id: lapsed.id, result: { kind: 'found', request: { ...lapsed, state: 'expired' } } })
}

let arrivals = 0

export function ApprovalFixtures() {
  const board = fixture.useStore((s) => s.board)
  const boxRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let off = false
    void seed(() => off)
    return () => {
      off = true
    }
  }, [])

  const reset = useCallback(() => {
    void seed(() => false)
  }, [])

  // A request arriving while the board is open: it prints line by line.
  const arrive = useCallback(() => {
    arrivals += 1
    const current = fixture.useStore.getState().board
    const open = current.cards.filter((c) => c.phase === 'open').map((c) => c.request)
    const list = parseApprovalList({
      requests: [
        ...open,
        request({
          id: `apr-2${String(arrivals).padStart(3, '0')}`,
          requested_at: new Date().toISOString(),
          dimension_id: `D${20 + arrivals}`,
          summary: `Slot width 8 → 8.2 mm for a sliding fit (${arrivals})`,
          change: { from: 8, to: 8.2, unit: 'mm' },
        }),
      ],
    })
    if (list.ok) fixture.dispatch({ type: 'polled', requests: list.requests, unreadable: current.unreadable })
  }, [])

  const show = useCallback(() => {
    const target = boxRef.current?.querySelector<HTMLElement>('[data-approval-open]')
    target?.scrollIntoView({ block: 'center' })
    target?.focus({ preventScroll: true })
  }, [])

  return (
    <div>
      <div className="mb-2 flex flex-wrap items-center gap-1.5">
        <button onClick={reset} className="cad-icon-btn h-6 px-1.5 text-[11px]" title="Put every card back in its fixture state">
          <RotateCcw size={11} /> <span className="ml-1">reset</span>
        </button>
        <button onClick={arrive} className="cad-icon-btn h-6 px-1.5 text-[11px]" title="A new request arrives while the board is open">
          a request arrives
        </button>
        <span className="text-[11px] text-muted-foreground">header badge:</span>
        <ApprovalCountBadge count={awaitingCount(board)} onShow={show} />
        <span className="text-[11px] text-muted-foreground">
          Approve or Decline on an open card runs the real call against no server: it fails in words and keeps its buttons.
        </span>
      </div>
      <div ref={boxRef} className="flex flex-wrap items-start gap-6">
        {[340, 560].map((w) => (
          <div key={w} style={{ width: w }} className="shrink-0 rounded-md border border-border/60 bg-card/95 px-3 py-1 text-sm">
            <div className="mb-1 font-mono text-[11px] text-muted-foreground">
              {w === 340 ? 'docked Blackboard' : 'wide board'} · {w} px
            </div>
            <ApprovalStack board={board} onDecide={fixture.decide} onDismiss={fixture.dismiss} onSeen={fixture.seen} />
          </div>
        ))}
      </div>
    </div>
  )
}
