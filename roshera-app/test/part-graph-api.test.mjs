// Run: node --experimental-strip-types --test test/part-graph-api.test.mjs
//
// The Target panel's client for the part graph (vault plan 2026-12-07,
// Task 11). A person approves the target they are LOOKING AT: the hash the
// panel shows is the hash the approval names, never one fetched again on the
// way (the server refuses a stale one, `part_graph.approve_needs_current_hash`).
import { test, beforeEach } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  approveTarget,
  waiveNode,
  fetchPartGraph,
  noTargetWords,
  PartGraphError,
} from '../src/lib/part-graph-api.ts'
import {
  approveBlockers,
  changeLines,
  freedomCount,
  checkWords,
  issueWords,
  kindWords,
  nodeDetailWords,
  sizeWords,
  orderedNodes,
  progressWords,
  statusMark,
} from '../src/lib/part-graph.ts'

const here = dirname(fileURLToPath(import.meta.url))
const src = (...p) => readFileSync(join(here, '..', 'src', ...p), 'utf8')

let calls = []
function answer(status, body) {
  globalThis.fetch = async (url, init = {}) => {
    calls.push({ url: String(url), init })
    return new Response(JSON.stringify(body), {
      status,
      headers: { 'Content-Type': 'application/json' },
    })
  }
}

beforeEach(() => {
  calls = []
})

test('approve_sends_the_displayed_hash', async () => {
  const shown = 'a1b2c3d4e5f6'
  answer(200, { graph: { kind: 'part', key: 'doc:main/pid:00ff' }, target_hash: shown, approved: true, by: 'user_admin' })
  const result = await approveTarget(shown)
  assert.equal(calls.length, 1, 'one request: the approval itself, no read of the graph first')
  assert.equal(calls[0].url, '/api/part-graph/target/approve')
  assert.equal(calls[0].init.method, 'POST')
  assert.deepEqual(JSON.parse(calls[0].init.body), { target_hash: shown })
  assert.equal(result.approved, true)
  assert.equal(result.target_hash, shown)
})

test('waive refuses an empty reason before sending', async () => {
  answer(200, { waived: true })
  for (const reason of ['', '   ', '\n\t']) {
    await assert.rejects(waiveNode('T2', reason), (e) => {
      assert.ok(e instanceof PartGraphError)
      assert.equal(e.code, 'reason_required')
      assert.match(e.message, /T2.*reason/)
      return true
    })
  }
  assert.equal(calls.length, 0, 'nothing reaches the server without a reason')
})

test('waive sends the node and the trimmed reason', async () => {
  answer(200, { graph: { kind: 'part', key: 'k' }, node: 'T4', waived: true, by: 'user_admin' })
  await waiveNode('T4', '  cosmetic edge, agreed with the customer  ')
  assert.equal(calls[0].url, '/api/part-graph/target/waive')
  assert.deepEqual(JSON.parse(calls[0].init.body), { node: 'T4', reason: 'cosmetic edge, agreed with the customer' })
})

// The body the server sends when an agent (or a caller who is not logged in)
// approves: `part_graph.rs::decide`, as `part_graph_route_tests.rs` reads it.
test('a refusal surfaces the rule in words', async () => {
  answer(403, {
    error_code: 'policy_denied',
    error:
      'target.approve is refused by policy part_graph.approval_needs_interactive_session: approving or waiving needs a person logged in to the app (not an API key, not the development bypass); nothing was changed',
    retryable: false,
    success: false,
    details: {
      gate: 'part_graph',
      decision: { decision: 'deny', policies: ['part_graph.approval_needs_interactive_session'] },
      current_hash: 'ffff',
    },
  })
  await assert.rejects(approveTarget('ffff'), (e) => {
    assert.ok(e instanceof PartGraphError)
    assert.equal(e.code, 'policy_denied')
    assert.deepEqual(e.policies, ['part_graph.approval_needs_interactive_session'])
    assert.match(e.message, /^Approving or waiving needs a person logged in to the app/)
    assert.match(e.message, /rule part_graph\.approval_needs_interactive_session/)
    assert.doesNotMatch(e.message, /HTTP|\b403\b|target\.approve is refused/)
    return true
  })
})

test('a refusal with no body still says what happened in words', async () => {
  globalThis.fetch = async (url, init = {}) => {
    calls.push({ url: String(url), init })
    return new Response('', { status: 403 })
  }
  await assert.rejects(approveTarget('ab'), (e) => {
    assert.ok(e instanceof PartGraphError)
    assert.doesNotMatch(e.message, /^HTTP/)
    assert.match(e.message, /refused/)
    return true
  })
})

// The app addresses the open document the way every viewport call does: it
// sends `X-Roshera-Part-Id` nowhere (grep src), so the server takes its
// active-document model (`part_mgr::resolve_keyed`) and finds the one
// targeted part in it (`part_graph.rs::graph_of`). A header here would point
// the panel at a different model than the viewport shows.
test('the part is the open document, addressed as the viewport addresses it', async () => {
  answer(200, { approved: true })
  await approveTarget('abc')
  await waiveNode('T1', 'why')
  answer(200, GRAPH)
  await fetchPartGraph()
  assert.equal(calls.length, 3)
  assert.equal(calls[2].url, '/api/part-graph')
  for (const c of calls) {
    const h = new Headers(c.init.headers)
    assert.equal(h.get('X-Roshera-Part-Id'), null, `${c.url} names no other part`)
    assert.equal(h.get('X-Roshera-Node'), null, `${c.url} builds no node`)
  }
  // The premise: no app request names a part document. If one starts to,
  // the panel must name the same part, and this test says so.
  const senders = []
  const walk = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const at = join(dir, e.name)
      if (e.isDirectory()) walk(at)
      else if (/\.tsx?$/.test(e.name) && /['"]X-Roshera-Part-Id['"]/i.test(readFileSync(at, 'utf8'))) senders.push(at)
    }
  }
  walk(join(here, '..', 'src'))
  assert.deepEqual(senders, [], 'the app sends X-Roshera-Part-Id from nowhere')
})

test('no target on the document reads as an empty state, never as an id', () => {
  const none = new PartGraphError('part_graph_scope_unresolved', 409, 'x', [], { candidates: [1, 4] })
  assert.match(noTargetWords(none), /No target/)
  assert.doesNotMatch(noTargetWords(none), /\d/)
  const many = new PartGraphError('part_graph_scope_unresolved', 409, 'x', [], {
    candidates: ['doc:main/pid:00ff', 'doc:main/pid:0aff'],
  })
  assert.match(noTargetWords(many), /more than one part/)
  assert.doesNotMatch(noTargetWords(many), /pid|doc:/)
  assert.equal(noTargetWords(new PartGraphError('policy_denied', 403, 'x')), null)
})

// The wire shapes below are literal: the same JSON is pinned on the server
// (part_graph_route_tests.rs `the_wire_shapes_the_panel_reads_are_pinned`
// and certify.rs `every_target_issue_serialises_with_its_kind`), so a change
// on either side breaks a test instead of the panel.
const MM = (nominal, tol) => ({ tol: { nominal, bound: { PlusMinus: { plus: tol, minus: tol } } }, unit: 'millimetre' })
const BAND = { lower: 7.95, upper: 8.05 }
const BLOCK = { length: MM(60, 0.1), width: MM(40, 0.1), height: MM(10, 0.1) }
const DIA_CHECK = { check: 'diameter', nominal: 8, measured: 8.2, within: false, how: 'the wall cylinder radius, doubled', ...BAND }

// A plate with a hole and a fillet, as GET /api/part-graph answers it.
const GRAPH = {
  graph: { kind: 'part', key: 'doc:main/pid:0000000000000000000000000000abcd' },
  target_hash: 'h1',
  approved: true,
  certificate: { fully_defined: true, dof: 0, freedoms: [], issues: [] },
  nodes: {
    T1: {
      name: 'Plate',
      kind: { kind: 'body', form: 'prismatic' },
      status: { kind: 'verified' },
      checks: [],
      depends_on: [],
      parameters: BLOCK,
      placement: [],
      intent: { text: 'the stock', source: { kind: 'design_rationale' } },
    },
    T2: {
      name: 'Bolt hole',
      kind: { kind: 'hole', form: 'simple', through: true },
      status: { kind: 'deviates', value: [DIA_CHECK] },
      checks: [DIA_CHECK],
      depends_on: ['T1'],
      parameters: { diameter: MM(8, 0.05) },
      placement: [
        { reference: { kind: 'frame' }, axis: { kind: 'x' }, value: MM(15, 0.1) },
        { reference: { kind: 'datum', value: 'A' }, axis: { kind: 'y' }, value: MM(0, 0.1) },
      ],
      intent: {
        text: 'clearance for an M8 bolt',
        source: { kind: 'drawing_callout', value: { sheet: '1', callout: 'Ø8 THRU' } },
      },
    },
    T10: {
      name: 'Edge round',
      kind: { kind: 'fillet' },
      status: { kind: 'ready' },
      checks: [],
      depends_on: ['T1'],
      parameters: { radius: MM(2, 0.2) },
      placement: [],
      intent: { text: 'no sharp edges', source: { kind: 'policy_rule', value: 'std.edges.break' } },
    },
  },
  unplanned: [],
  todo: [],
  progress: { verified: 1, total: 3, building: 0, deviates: 1, failed: 0, waived: 0, ready: ['T10'] },
  complete: false,
  as_built: { solid: 17, part_key: 'doc:main/pid:abcd' },
  deferred: [],
  measured: [],
  graph_hash: 'gh',
  freedoms: [],
}

test('the words a person reads carry no kernel ids', () => {
  const ids = /pid|solid|face \d|\b17\b|doc:/
  for (const [id, n] of orderedNodes(GRAPH.nodes)) {
    const line = `${id} ${n.name} ${kindWords(n.kind)} ${statusMark(n.status).words} ${n.checks.map(checkWords).join(' ')}`
    assert.doesNotMatch(line, ids, line)
  }
  assert.deepEqual(orderedNodes(GRAPH.nodes).map(([id]) => id), ['T1', 'T2', 'T10'])
  assert.equal(progressWords(GRAPH.progress), '1 of 3 verified · 1 deviates')
  assert.equal(checkWords(GRAPH.nodes.T2.checks[0]), '✗ diameter 8.2 measured vs 8 nominal, allowed 7.95 to 8.05')
  assert.equal(kindWords(GRAPH.nodes.T2.kind), 'Hole, through')
})

test('a check with no band says nothing it does not know', () => {
  const { lower, upper, ...noBand } = DIA_CHECK
  void lower
  void upper
  assert.equal(checkWords(noBand), '✗ diameter 8.2 measured vs 8 nominal')
})

test('a size reads as a drawing writes it, whatever its tolerance', () => {
  assert.equal(sizeWords(MM(8, 0.05)), '8 ±0.05 mm')
  assert.equal(
    sizeWords({ tol: { nominal: 8, bound: { PlusMinus: { plus: 0.1, minus: 0.05 } } }, unit: 'millimetre' }),
    '8 +0.1/−0.05 mm',
  )
  assert.equal(
    sizeWords({ tol: { nominal: 8, bound: { Limits: { upper: 8.05, lower: 7.95 } } }, unit: 'millimetre' }),
    '7.95 to 8.05 mm',
  )
  assert.equal(sizeWords({ tol: { nominal: 8, bound: { Fit: { designation: 'H7' } } }, unit: 'millimetre' }), '8 mm H7')
  assert.equal(
    sizeWords({ tol: { nominal: 90, bound: { PlusMinus: { plus: 0.5, minus: 0.5 } } }, unit: 'degree' }),
    '90° ±0.5°',
  )
})

test('a node reads as the target states it: sizes, placement, why it is there, its callout', () => {
  const t2 = nodeDetailWords(GRAPH.nodes.T2)
  assert.deepEqual(t2.sizes, ['diameter 8 ±0.05 mm'])
  assert.deepEqual(t2.placement, ['15 ±0.1 mm along X from the part frame', '0 ±0.1 mm along Y from datum A'])
  assert.equal(t2.intent, 'clearance for an M8 bolt')
  assert.equal(t2.source, 'from the drawing')
  assert.equal(t2.callout, 'sheet 1: Ø8 THRU')
  const t1 = nodeDetailWords(GRAPH.nodes.T1)
  assert.deepEqual(t1.sizes, ['length 60 ±0.1 mm', 'width 40 ±0.1 mm', 'height 10 ±0.1 mm'])
  assert.equal(t1.source, 'design reasoning')
  assert.equal(t1.callout, null)
  assert.equal(nodeDetailWords(GRAPH.nodes.T10).source, 'rule std.edges.break')
  for (const n of Object.values(GRAPH.nodes)) {
    const d = nodeDetailWords(n)
    assert.doesNotMatch([...d.sizes, ...d.placement, d.intent, d.source, d.callout ?? ''].join(' '), /pid|solid|doc:/)
  }
})

test('every reason a target is not fully defined is said in words', () => {
  // The three shapes the server changed to named fields (2026-12-14).
  const words = issueWords(
    [
      { kind: 'dependency_cycle', nodes: ['T2', 'T10'] },
      { kind: 'freeform_without_checks', node: 'T1' },
      { kind: 'duplicate_id', node: 'T2' },
    ],
    GRAPH.nodes,
  )
  assert.deepEqual(words, [
    'T2 Bolt hole and T10 Edge round depend on each other in a loop, so none can be built first',
    'T1 Plate: a freeform node with no check can never be verified',
    'T2 is declared more than once',
  ])
})

test('approve is held back, in words, until the target is fully defined', () => {
  assert.deepEqual(approveBlockers(GRAPH), [])
  const open = {
    ...GRAPH,
    certificate: {
      fully_defined: false,
      dof: 1,
      freedoms: [{ node: 'T2', free: [{ kind: 'position', value: { kind: 'y' } }] }],
      issues: [
        { kind: 'under_placed', node: 'T2', free: [{ kind: 'y' }] },
        { kind: 'missing_tolerance', node: 'T1', name: 'height' },
      ],
    },
    freedoms: ['T2 Bolt hole: its distance along Y is not given'],
  }
  assert.equal(freedomCount(open), '1 position still open')
  assert.equal(
    freedomCount({
      ...open,
      certificate: {
        ...open.certificate,
        freedoms: [
          { node: 'T2', free: [{ kind: 'position', value: { kind: 'y' } }, { kind: 'extent', value: 'depth' }] },
          { node: 'T3', free: [{ kind: 'size', value: 'radius' }, { kind: 'orientation', value: 'the edges it rounds' }] },
        ],
      },
    }),
    '1 position, 2 sizes and 1 attachment still open',
  )
  assert.deepEqual(approveBlockers(open), [
    'T2 Bolt hole: its distance along Y is not given',
    'T1 Plate: its height has no tolerance a measurement can be judged against',
  ])
})

test('a change on screen says what changed', () => {
  const before = { ...GRAPH, nodes: { ...GRAPH.nodes, T10: { ...GRAPH.nodes.T10, status: { kind: 'planned' } } } }
  const after = { ...GRAPH, approved: false, target_hash: 'h2' }
  const lines = changeLines(before, after)
  assert.ok(lines.some((l) => /approval no longer counts/.test(l)), lines.join('\n'))
  assert.ok(lines.includes('T10 Edge round: ◌ not built → ◌ not built · ready to build'), lines.join('\n'))
})

// Disconnection gate: built but wired to nothing has happened 14 times here.
test('the panel is mounted by the panels host and drives the client', () => {
  const host = src('components', 'panels', 'Timeline.tsx')
  assert.match(host, /lazy\(\(\) => import\('\.\/TargetPanel'\)\)/, 'Timeline lazy-loads the Target panel')
  assert.match(host, /<TargetPanel\b/, 'Timeline renders the Target panel')
  assert.match(host, /onClick=\{\(\) => setTargetOpen\(/, 'a button in Timeline opens it')
  const panel = src('components', 'panels', 'TargetPanel.tsx')
  assert.match(panel, /from '@\/lib\/part-graph-api'/, 'the panel imports the client')
  assert.ok(panel.includes('nodeDetailWords(node)'), 'each node card shows the target statement of the node')
  for (const fn of ['fetchPartGraph(', 'approveTarget(', 'waiveNode(']) {
    assert.ok(panel.includes(fn), `the panel calls ${fn}`)
  }
})
