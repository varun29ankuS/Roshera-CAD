// Run: node --experimental-strip-types --test test/approvals.test.mjs
//
// The agent asks to change a part's value (a bore 10 -> 8 mm); the backend's
// Cedar policy refuses it until a PERSON approves. The app is where that
// person sees the request and answers it, with one click. These pin the
// logic under the Approval card (src/lib/approvals.ts): reading the wire's
// requests, the card's state transitions, and the decision call -- including
// the races a 3 s poll invites (a poll landing after the decision must not
// re-open the card; a failed poll must not erase the cards on screen).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  parseApprovalRequest,
  parseApprovalList,
  formatChange,
  formatAskedAt,
  errorText,
  postDecision,
  fetchRequest,
  initialApprovals,
  reduceApprovals,
  awaitingCount,
  resultLine,
  createApprovalsClient,
} from '../src/lib/approvals.ts'

/** One request exactly as the contract's GET returns it. */
function wire(over = {}) {
  return {
    id: 'req-1',
    action: 'set_dimension',
    drawing_id: '3f2a1b9c-0000-4000-8000-000000000001',
    dimension_id: 'D12',
    summary: 'Bore B1 to 8 mm for the 8 mm dowel',
    change: { from: 10, to: 8, unit: 'mm' },
    requested_by: { agent: 'goose', user_id: 'varun' },
    requested_at: '2026-11-30T10:00:00Z',
    state: 'pending',
    ...over,
  }
}

function json(body, status = 200) {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
}

/** A transport that records every call and answers with `respond`. */
function recorder(respond) {
  const calls = []
  const transport = async (url, init = {}) => {
    calls.push({ url, init })
    return respond(url, init)
  }
  return { calls, transport }
}

const poll = (requests, unreadable = []) => ({ type: 'polled', requests, unreadable })
const card = (board, id) => board.cards.find((c) => c.request.id === id)

// ── Reading the wire ─────────────────────────────────────────────────

test('a request in the contract shape reads, with every field kept', () => {
  const r = parseApprovalRequest(wire())
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.request.id, 'req-1')
  assert.equal(r.request.dimension_id, 'D12')
  assert.deepEqual(r.request.change, { from: 10, to: 8, unit: 'mm' })
  assert.deepEqual(r.request.requested_by, { agent: 'goose', user_id: 'varun' })
})

test('a design-history request (the mould verb) reads with no drawing at all', () => {
  // The backend's mould refusal binds a timeline parameter, not a sheet, so
  // it sends drawing_id AND dimension_id as null (approvals.rs to_wire).
  const r = parseApprovalRequest(
    wire({ action: 'mould_parameter', drawing_id: null, dimension_id: null, change: { from: '10', to: '8', unit: 'mm' } }),
  )
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.request.drawing_id, null)
  assert.equal(r.request.dimension_id, null)
})

test('a request with no value change and no dimension still reads', () => {
  const r = parseApprovalRequest(wire({ change: null, dimension_id: null, action: 'suppress_dimension' }))
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.request.change, null)
  assert.equal(r.request.dimension_id, null)
})

test('a state outside the contract is refused, never guessed', () => {
  const r = parseApprovalRequest(wire({ state: 'maybe' }))
  assert.equal(r.ok, false)
  assert.match(r.error, /state/)
})

test('a request without an id cannot be answered, so it does not read', () => {
  const { id: _drop, ...noId } = wire()
  assert.equal(parseApprovalRequest(noId).ok, false)
})

test('one malformed request does not sink the list, and is not dropped silently', () => {
  const r = parseApprovalList({ requests: [wire({ id: 'a' }), wire({ id: 'b', state: 'maybe' }), wire({ id: 'c' })] })
  assert.equal(r.ok, true)
  assert.deepEqual(r.requests.map((q) => q.id).sort(), ['a', 'c'])
  assert.equal(r.unreadable.length, 1)
  assert.match(r.unreadable[0], /\bb\b/, 'names the request it could not read')
})

test('a body that is not {requests: [...]} is an error, not an empty list', () => {
  assert.equal(parseApprovalList({ items: [] }).ok, false)
  assert.equal(parseApprovalList(null).ok, false)
})

// ── Words on the card ────────────────────────────────────────────────

test('the change is the values the agent sent, verbatim -- no rounding, no invented symbol', () => {
  assert.equal(formatChange({ from: 10, to: 8, unit: 'mm' }), '10 → 8 mm')
  assert.equal(formatChange({ from: 12.0005, to: 12.0004, unit: 'mm' }), '12.0005 → 12.0004 mm')
  assert.equal(formatChange({ from: 'Ø10', to: 'Ø8', unit: 'mm' }), 'Ø10 → Ø8 mm')
  assert.equal(formatChange({ from: 3, to: 4, unit: null }), '3 → 4')
})

test('when it was asked is an absolute local time; another day carries its date', () => {
  const asked = new Date(2026, 10, 30, 9, 5, 0)
  assert.equal(formatAskedAt(asked.toISOString(), new Date(2026, 10, 30, 17, 0)), '09:05')
  assert.equal(formatAskedAt(asked.toISOString(), new Date(2026, 11, 1, 8, 0)), '2026-11-30 09:05')
  assert.equal(formatAskedAt('not a time', new Date()), 'not a time')
})

test('an error is the server\'s own words, with its hint', () => {
  const e = errorText(
    {
      success: false,
      error_code: 'policy_denied',
      error: 'the drawing policy refused create_approval (authority.approval_is_human)',
      retryable: false,
      hint: 'Only a person confirms a change: ask the engineer to confirm it in the app.',
    },
    403,
  )
  assert.match(e.text, /authority\.approval_is_human/)
  assert.match(e.hint, /Only a person confirms/)
  assert.equal(e.code, 'policy_denied')
  const bare = errorText(null, 502)
  assert.match(bare.text, /HTTP 502/)
  assert.equal(bare.hint, null)
})

// ── The decision call ────────────────────────────────────────────────

test('the decision is POSTed to the request, as a person: JSON, trimmed note, no agent header', async () => {
  const r = recorder(() => json({ state: 'approved', approval_id: 'ap-9' }))
  await postDecision({ transport: r.transport, base: 'http://h' }, 'req/1 2', 'approve', '  dowel is 8 mm  ')
  assert.equal(r.calls.length, 1)
  const { url, init } = r.calls[0]
  assert.equal(url, 'http://h/api/approvals/requests/req%2F1%202/decision')
  assert.equal(init.method, 'POST')
  const headers = new Headers(init.headers)
  assert.equal(headers.get('content-type'), 'application/json')
  for (const [name] of headers) assert.doesNotMatch(name, /roshera-agent/i, 'the app is a person: no agent header')
  assert.deepEqual(JSON.parse(init.body), { decision: 'approve', note: 'dowel is 8 mm' })
})

test('a blank note is left out of the body', async () => {
  const r = recorder(() => json({ state: 'declined' }))
  await postDecision({ transport: r.transport, base: '' }, 'req-1', 'decline', '   ')
  assert.deepEqual(JSON.parse(r.calls[0].init.body), { decision: 'decline' })
})

test('the outcome is the state the server answered, not the button pressed', async () => {
  const api = (res) => ({ transport: async () => res, base: '' })
  assert.deepEqual(await postDecision(api(json({ state: 'approved', approval_id: 'ap-9' })), 'r', 'approve', ''), {
    ok: true,
    state: 'approved',
    approvalId: 'ap-9',
  })
  // The request lapsed while the person read it: say so, never "Approved".
  const lapsed = await postDecision(api(json({ state: 'expired' })), 'r', 'approve', '')
  assert.equal(lapsed.ok, true)
  assert.equal(lapsed.state, 'expired')
})

test('a refused, unreachable or unreadable answer comes back as words', async () => {
  const refused = await postDecision(
    { transport: async () => json({ success: false, error_code: 'conflict', error: 'request req-1 is no longer pending', retryable: false }, 409), base: '' },
    'req-1',
    'approve',
    '',
  )
  assert.equal(refused.ok, false)
  assert.equal(refused.error.text, 'request req-1 is no longer pending')

  const down = await postDecision({ transport: async () => { throw new TypeError('Failed to fetch') }, base: '' }, 'r', 'approve', '')
  assert.equal(down.ok, false)
  assert.match(down.error.text, /could not be reached.*Failed to fetch/)

  const garbled = await postDecision({ transport: async () => new Response('<html>bad gateway</html>', { status: 502 }), base: '' }, 'r', 'approve', '')
  assert.equal(garbled.ok, false)
  assert.match(garbled.error.text, /HTTP 502/)

  // A 2xx that names no state: the outcome is unknown, so it is not a success.
  const mute = await postDecision({ transport: async () => json({ ok: true }), base: '' }, 'r', 'approve', '')
  assert.equal(mute.ok, false)
})

test('a request the server no longer has reads as gone; a failed look is not "gone"', async () => {
  const gone = await fetchRequest({ transport: async () => json({ success: false, error_code: 'not_found', error: 'no such request', retryable: false }, 404), base: '' }, 'r')
  assert.equal(gone.kind, 'gone')
  const failed = await fetchRequest({ transport: async () => { throw new TypeError('Failed to fetch') }, base: '' }, 'r')
  assert.equal(failed.kind, 'failed')
  const found = await fetchRequest({ transport: async () => json(wire({ state: 'expired' })), base: '' }, 'req-1')
  assert.equal(found.kind, 'found')
  assert.equal(found.request.state, 'expired')
})

// ── State transitions ────────────────────────────────────────────────

test('pending requests stack newest first; only those arriving after the first look print', () => {
  let b = reduceApprovals(initialApprovals, poll([
    wire({ id: 'old', requested_at: '2026-11-30T09:00:00Z' }),
    wire({ id: 'new', requested_at: '2026-11-30T11:00:00Z' }),
  ]))
  assert.deepEqual(b.cards.map((c) => c.request.id), ['new', 'old'])
  assert.ok(b.cards.every((c) => c.phase === 'open' && !c.fresh), 'already waiting when the board opened: no print')
  b = reduceApprovals(b, poll([
    wire({ id: 'old', requested_at: '2026-11-30T09:00:00Z' }),
    wire({ id: 'new', requested_at: '2026-11-30T11:00:00Z' }),
    wire({ id: 'newest', requested_at: '2026-11-30T12:00:00Z' }),
  ]))
  assert.deepEqual(b.cards.map((c) => c.request.id), ['newest', 'new', 'old'])
  assert.equal(card(b, 'newest').fresh, true, 'arrived live: prints')
  b = reduceApprovals(b, { type: 'seen', id: 'newest' })
  assert.equal(card(b, 'newest').fresh, false, 'printed once, never again')
})

test('a poll that lands after the decision does not re-open the card', () => {
  let b = reduceApprovals(initialApprovals, poll([wire()]))
  b = reduceApprovals(b, { type: 'sending', id: 'req-1', decision: 'approve', note: '' })
  // The poll left before the POST did, and still lists the request pending.
  b = reduceApprovals(b, poll([wire()]))
  assert.equal(card(b, 'req-1').phase, 'sending')
  b = reduceApprovals(b, { type: 'decided', id: 'req-1', outcome: { ok: true, state: 'approved', approvalId: 'ap-9' } })
  b = reduceApprovals(b, poll([wire()]))
  const c = card(b, 'req-1')
  assert.equal(c.phase, 'resolved')
  assert.deepEqual(c.result, { state: 'approved', byYou: true, approvalId: 'ap-9' })
  // And it stays on the board after it leaves the pending list.
  b = reduceApprovals(b, poll([]))
  assert.equal(card(b, 'req-1').phase, 'resolved')
})

test('a failed poll keeps the cards on screen', () => {
  let b = reduceApprovals(initialApprovals, poll([wire({ id: 'a' }), wire({ id: 'b' })]))
  b = reduceApprovals(b, { type: 'poll-failed', error: 'HTTP 429' })
  assert.deepEqual(b.cards.map((c) => c.request.id).sort(), ['a', 'b'])
  assert.ok(b.cards.every((c) => c.phase === 'open'))
  assert.equal(b.pollError, 'HTTP 429')
  b = reduceApprovals(b, poll([wire({ id: 'a' }), wire({ id: 'b' })]))
  assert.equal(b.pollError, null)
})

test('a refused decision keeps the buttons and shows the reason; a second press is ignored', () => {
  let b = reduceApprovals(initialApprovals, poll([wire()]))
  b = reduceApprovals(b, { type: 'sending', id: 'req-1', decision: 'approve', note: 'ok' })
  const again = reduceApprovals(b, { type: 'sending', id: 'req-1', decision: 'decline', note: '' })
  assert.equal(card(again, 'req-1').decision, 'approve', 'one decision in flight at a time')
  b = reduceApprovals(b, {
    type: 'decided',
    id: 'req-1',
    outcome: { ok: false, error: { text: 'request req-1 is no longer pending', hint: null, code: 'conflict' } },
  })
  const c = card(b, 'req-1')
  assert.equal(c.phase, 'open')
  assert.equal(c.error.text, 'request req-1 is no longer pending')
  assert.equal(c.result, null)
})

test('a request that leaves the pending list without our decision is looked up, then closed honestly', () => {
  let b = reduceApprovals(initialApprovals, poll([wire({ id: 'a' }), wire({ id: 'b' }), wire({ id: 'c' })]))
  b = reduceApprovals(b, poll([]))
  assert.ok(b.cards.every((c) => c.phase === 'checking'))
  b = reduceApprovals(b, { type: 'checked', id: 'a', result: { kind: 'found', request: wire({ id: 'a', state: 'expired' }) } })
  b = reduceApprovals(b, { type: 'checked', id: 'b', result: { kind: 'gone' } })
  b = reduceApprovals(b, { type: 'checked', id: 'c', result: { kind: 'failed', error: 'HTTP 503' } })
  assert.deepEqual(card(b, 'a').result, { state: 'expired', byYou: false, approvalId: null })
  assert.deepEqual(card(b, 'b').result, { state: 'gone', byYou: false, approvalId: null })
  assert.equal(card(b, 'c').phase, 'checking', 'not known yet: looked up again on the next poll')
})

test('the badge counts what is waiting on a person, nothing else', () => {
  let b = reduceApprovals(initialApprovals, poll([wire({ id: 'a' }), wire({ id: 'b' }), wire({ id: 'c' })]))
  assert.equal(awaitingCount(b), 3)
  b = reduceApprovals(b, { type: 'sending', id: 'a', decision: 'approve', note: '' })
  b = reduceApprovals(b, { type: 'decided', id: 'a', outcome: { ok: true, state: 'approved', approvalId: null } })
  assert.equal(awaitingCount(b), 2)
  b = reduceApprovals(b, { type: 'dismiss', id: 'a' })
  assert.equal(card(b, 'a'), undefined, 'a decided card can be put away')
  b = reduceApprovals(b, { type: 'dismiss', id: 'b' })
  assert.ok(card(b, 'b'), 'an open request cannot be dismissed unanswered')
})

test('the result line says what happened and who did it', () => {
  const resolved = (state, byYou) => ({ phase: 'resolved', result: { state, byYou, approvalId: null } })
  assert.equal(resultLine(resolved('approved', true)), 'Approved by you · the agent may retry')
  assert.equal(resultLine(resolved('declined', true)), 'Declined')
  assert.equal(resultLine(resolved('approved', false)), 'Approved elsewhere · the agent may retry')
  assert.match(resultLine(resolved('expired', false)), /^Expired/)
  assert.equal(resultLine({ phase: 'open', result: null }), null)
})

// ── The client: polling and deciding against a transport ────────────

function harness(respond) {
  let board = initialApprovals
  const r = recorder(respond)
  const client = createApprovalsClient({
    transport: r.transport,
    base: '',
    dispatch: (e) => {
      board = reduceApprovals(board, e)
    },
    getState: () => board,
  })
  return { client, calls: r.calls, board: () => board }
}

test('a poll lists pending requests; a vanished one is looked up once', async () => {
  let pending = [wire({ id: 'a' })]
  const h = harness((url) => {
    if (url.endsWith('/api/approvals/requests?state=pending')) return json({ requests: pending })
    if (url.endsWith('/api/approvals/requests/a')) return json(wire({ id: 'a', state: 'expired' }))
    return json({}, 500)
  })
  await h.client.poll()
  assert.equal(card(h.board(), 'a').phase, 'open')
  pending = []
  await h.client.poll()
  assert.deepEqual(card(h.board(), 'a').result, { state: 'expired', byYou: false, approvalId: null })
  const lookups = h.calls.filter((c) => c.url.endsWith('/api/approvals/requests/a'))
  assert.equal(lookups.length, 1)
  await h.client.poll()
  assert.equal(h.calls.filter((c) => c.url.endsWith('/api/approvals/requests/a')).length, 1, 'no polling for a closed card')
})

test('two polls at once share one request', async () => {
  const h = harness(() => json({ requests: [] }))
  await Promise.all([h.client.poll(), h.client.poll()])
  assert.equal(h.calls.length, 1)
})

// ── Wired to the board (a capability nobody calls is the defect this repo
// keeps finding: see roshera-backend/CLAUDE.md "Disconnection gate") ──────

test('the Blackboard polls while open, counts in its header, and shows the cards', () => {
  const here = dirname(fileURLToPath(import.meta.url))
  const board = readFileSync(join(here, '..', 'src', 'components', 'panels', 'Blackboard.tsx'), 'utf8')
  assert.ok(board.includes('useApprovalPolling(isPanelOpen)'), 'polls while the panel is open')
  assert.ok(/<ApprovalCountBadge\s+count=\{approvalsWaiting\}\s+onShow=\{showApprovals\}/.test(board), 'the header counts what waits on you')
  assert.ok(/<ApprovalStack\s+board=\{board\}\s+onDecide=\{approvals\.decide\}/.test(board), 'the cards decide through the store')
  assert.ok(board.includes('<LiveApprovals />'), 'the cards render in the board body')
  const store = readFileSync(join(here, '..', 'src', 'stores', 'approvals-store.ts'), 'utf8')
  assert.ok(/load:\s*\(\)\s*=>\s*approvals\.client\.poll\(\)/.test(store), 'the shared poll drives the client')
  assert.ok(/transport:\s*\(url, init\)\s*=>\s*fetch\(url, init\)/.test(store), "through the app's authenticated fetch")
})

test('a double click sends one decision, and the card shows the answer', async () => {
  const h = harness((url, init) => {
    if ((init.method ?? 'GET') === 'POST') return json({ state: 'approved', approval_id: 'ap-1' })
    return json({ requests: [wire()] })
  })
  await h.client.poll()
  await Promise.all([h.client.decide('req-1', 'approve', ''), h.client.decide('req-1', 'approve', '')])
  assert.equal(h.calls.filter((c) => c.init.method === 'POST').length, 1)
  assert.equal(resultLine(card(h.board(), 'req-1')), 'Approved by you · the agent may retry')
})
