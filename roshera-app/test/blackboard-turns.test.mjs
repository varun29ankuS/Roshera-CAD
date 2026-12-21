// Run: node --experimental-strip-types --test test/blackboard-turns.test.mjs
//
// The board's turn view (round B1, 2026-12-21): one header per turn with its
// counts and verdicts, one row per operation, the agent's words cut to a lead
// with the working folded behind "show working", and -- the records rule --
// every stored line still drawn exactly once, old format or new.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupBlackboardLines, groupBlackboardByCheckpoint } from '../src/lib/blackboard-groups.ts'
import {
  boardItems,
  isStepOnlyLine,
  splitWorking,
  turnHeadline,
  turnsByFirstLine,
  turnHasHeader,
} from '../src/lib/blackboard-turns.ts'
import { cardsInText } from '../src/lib/blackboard-line-state.ts'
import { PLATE_TURN_RECORDED, PLATE_TURN_STEPS } from '../src/components/dev/blackboard-turn-fixtures.ts'

const T0 = 1_797_857_934_955
const asLines = (fx, gapMs = 0) =>
  fx.map((l, i) => ({ ...l, createdAt: T0 + i * gapMs, updatedAt: T0 + i * gapMs }))

/** Every line id the section would draw, from groups and folded logs alike. */
function drawnIds(items) {
  const ids = []
  for (const it of items) {
    if (it.kind === 'group') ids.push(...(it.group.kind === 'line' ? [it.group.line.id] : it.group.lines.map((l) => l.id)))
    if (it.kind === 'log') ids.push(...it.lines.map((l) => l.id))
  }
  return ids
}

for (const [name, fx] of [['recorded (old format)', PLATE_TURN_RECORDED], ['step rows', PLATE_TURN_STEPS]]) {
  test(`${name}: every line is drawn exactly once, in order`, () => {
    const lines = asLines(fx)
    const items = boardItems(groupBlackboardLines(lines), turnsByFirstLine(lines))
    const ids = drawnIds(items)
    assert.equal(new Set(ids).size, ids.length, 'no line twice')
    assert.deepEqual([...ids].sort(), lines.map((l) => l.id).sort(), 'no line lost')
  })
}

test('recorded turn: still drawn as it was -- its echoes stay in place, nothing folded', () => {
  const lines = asLines(PLATE_TURN_RECORDED)
  const items = boardItems(groupBlackboardLines(lines), turnsByFirstLine(lines))
  assert.equal(items.filter((i) => i.kind === 'log').length, 0)
  const strips = items.filter((i) => i.kind === 'group' && i.group.kind === 'build-strip')
  assert.equal(strips.length, 1, 'the six echoes still fold into the one build strip they always did')
})

test('recorded turn: every card in it still parses (records keep rendering)', () => {
  const kinds = PLATE_TURN_RECORDED.flatMap((l) => cardsInText(l.text).map((c) => c.kind))
  assert.deepEqual(kinds, ['refusal', 'soundness', 'part', 'choices'])
})

test('recorded turn: the header counts its kernel echoes as steps and its refusal card', () => {
  const lines = asLines(PLATE_TURN_RECORDED)
  const turn = [...turnsByFirstLine(lines).values()].find((t) => t.firstLineId === 'old-x8-2')
  assert.ok(turn, 'the agent turn starts at the first agent line')
  assert.equal(turn.summary.steps, 7)
  assert.equal(turn.summary.fromRows, false)
  assert.equal(turn.summary.refused, 1)
  assert.equal(turn.summary.questions, 1)
  assert.equal(turn.summary.partId, 3)
  assert.equal(turn.summary.seconds, null, 'no time shown for a turn under a second')
})

test('step-row turn: one row per operation, the echoes folded once at the turn end', () => {
  const lines = asLines(PLATE_TURN_STEPS, 2000)
  const turns = turnsByFirstLine(lines)
  const items = boardItems(groupBlackboardLines(lines), turns)
  const turn = turns.get('new-2')
  assert.equal(turn.summary.fromRows, true)
  assert.equal(turn.summary.steps, 6)
  assert.equal(turn.summary.refused, 1)
  assert.equal(turn.summary.questions, 1)
  assert.equal(turn.summary.seconds, 32)
  const logs = items.filter((i) => i.kind === 'log')
  assert.equal(logs.length, 1, 'one folded kernel log for the turn')
  assert.equal(logs[0].lines.length, 7)
  assert.ok(items.findIndex((i) => i.kind === 'log') > items.findLastIndex((i) => i.kind === 'group'), 'after the last line')
  const echoesInFlow = items.filter((i) => i.kind === 'group' && (i.group.kind === 'build-strip' || i.group.line.text.startsWith('Created ')))
  assert.equal(echoesInFlow.length, 0, 'no echo repeats a row in the flow')
})

test('the header goes before the turn, once', () => {
  const lines = asLines(PLATE_TURN_STEPS)
  const items = boardItems(groupBlackboardLines(lines), turnsByFirstLine(lines))
  const headers = items.map((it, i) => [it, i]).filter(([it]) => it.kind === 'header')
  assert.equal(headers.length, 1)
  const next = items[headers[0][1] + 1]
  assert.equal(next.kind, 'group')
  assert.equal(next.group.line.id, 'new-2')
})

test('a prose-only turn gets no header', () => {
  const lines = asLines([
    { id: 'u', author: 'user', text: 'What is ISO 4762?' },
    { id: 'a', author: 'agent', text: 'The standard for socket-head cap screws.' },
  ])
  const items = boardItems(groupBlackboardLines(lines), turnsByFirstLine(lines))
  assert.equal(items.filter((i) => i.kind === 'header').length, 0)
})

test('checkpoint sections still hold every line with the turn view', () => {
  const lines = asLines(PLATE_TURN_STEPS, 1000)
  const sections = groupBlackboardByCheckpoint(lines, [{ id: 'cp', name: 'Holes', createdAt: T0 + 4500 }])
  const turns = turnsByFirstLine(lines)
  const ids = sections.flatMap((s) => drawnIds(boardItems(s.groups, turns)))
  assert.deepEqual([...ids].sort(), lines.map((l) => l.id).sort())
})

test('the headline reads like the mockup', () => {
  const words = turnHeadline({ steps: 6, refused: 1, failed: 0, questions: 1, seconds: 38, partId: 3, fromRows: true }).map((w) => w.text)
  assert.deepEqual(words, ['6 steps', '1 refused', '1 question', '38 s'])
  assert.deepEqual(turnHeadline({ steps: 1, refused: 0, failed: 1, questions: 0, seconds: 75, partId: null, fromRows: true }).map((w) => w.text), ['1 step', '1 failed', '1 min 15 s'])
})

test('a line of step rows alone is drawn as rows; anything else is not', () => {
  assert.equal(isStepOnlyLine(PLATE_TURN_STEPS[3].text), true)
  assert.equal(isStepOnlyLine(PLATE_TURN_STEPS[3].text + '\n\n' + PLATE_TURN_STEPS[9].text), true)
  assert.equal(isStepOnlyLine('Done.\n\n' + PLATE_TURN_STEPS[3].text), false)
  assert.equal(isStepOnlyLine(PLATE_TURN_STEPS[15].text), true, 'a SOUND certificate reads as one Check row')
  assert.equal(isStepOnlyLine(PLATE_TURN_STEPS[16].text), false, 'a part card is not a row')
  const unsound = '```roshera:soundness\n{"sound":false,"watertight":false}\n```'
  assert.equal(isStepOnlyLine(unsound), false, 'an unsound certificate stays a card')
  assert.equal(isStepOnlyLine('```roshera:soundness\n{"sound":null}\n```'), false, 'a partial one too')
})

test('the agent lead: two sentences, the working behind "show working"', () => {
  const { lead, working } = splitWorking(PLATE_TURN_STEPS[1].text)
  assert.match(lead, /^Counterbores sized/)
  assert.match(lead, /so I kept it\.$/)
  assert.match(working, /^An M8 socket-head cap screw/)
  // The recorded one-paragraph line: first two sentences lead, the rest folds.
  const rec = splitWorking(PLATE_TURN_RECORDED[1].text)
  assert.match(rec.lead, /^Sizing the counterbores before cutting\. An M8 socket-head/)
  assert.ok(rec.working && rec.working.startsWith('The hole pattern'), rec.working)
})

test('never folded: short replies, math decimals, cards, lists, "Option A:" questions', () => {
  assert.deepEqual(splitWorking('Done. The plate is sound.'), { lead: 'Done. The plate is sound.', working: null })
  assert.equal(splitWorking('Seat is 8.6 mm deep. Wall is $t = 2.5$ mm. Kept.').working, 'Kept.')
  assert.equal(splitWorking('Since $a. B$ holds. Then c. Then d.').lead, 'Since $a. B$ holds. Then c.')
  const withCard = 'Checked it.\n\n```roshera:soundness\n{"sound":true}\n```'
  assert.equal(splitWorking(withCard).working, null)
  assert.equal(splitWorking('- one\n- two\n\nmore').working, null)
  assert.equal(splitWorking('Pick one.\n\nOption A: steel\nOption B: brass').working, null)
})

test('a refused operation counts once, whether its row is a step or its refusal card', () => {
  const refusalCard = PLATE_TURN_RECORDED.find((l) => l.text.startsWith('```roshera:refusal'))
  const lines = asLines([
    PLATE_TURN_STEPS[0],
    PLATE_TURN_STEPS[3], // done step
    { ...refusalCard, id: 'r-card' }, // a refused operation, posted as its card
    PLATE_TURN_STEPS[10], // another refused operation, posted as a refused step row
  ])
  const turn = turnsByFirstLine(lines).get(PLATE_TURN_STEPS[3].id)
  assert.equal(turn.summary.refused, 2)
  assert.equal(turn.summary.steps, 2)
})

test('only the newest turn that names a part is the latest (a later Q&A turn does not take it)', () => {
  const lines = asLines([
    ...PLATE_TURN_STEPS,
    { id: 'q', author: 'user', text: 'What thread is M8?' },
    { id: 'a', author: 'agent', text: 'ISO metric coarse, 1.25 mm pitch.' },
  ])
  const turns = [...turnsByFirstLine(lines).values()]
  assert.deepEqual(turns.filter((t) => t.latest).map((t) => t.firstLineId), ['new-2'])
})

// Round B2 (2026-12-21): the MCP server writes one row per operation itself
// (roshera-mcp src/step_rows.ts), so a modelling turn now holds the SERVER's
// rows -- a single row, a program's rows in one line, a refused row carrying
// its reason and code -- beside the kernel's "Created ..." echoes, and no
// refusal card for the refused operation. These are the lines exactly as the
// server writes them (its buildStepFence output).
const AUTO_BOX = '```roshera:step\n{"op":"box","title":"Box","value":"120 × 80 × 16","status":"done","part_id":3}\n```'
const AUTO_PROGRAM =
  '```roshera:step\n{"op":"hole","title":"Hole ×4","value":"Ø9","status":"done","part_id":5}\n```\n' +
  '```roshera:step\n{"op":"cylinder","title":"Cylinder","value":"Ø15 × 8.6","status":"done","part_id":6}\n```'
const AUTO_REFUSED =
  '```roshera:step\n{"op":"fillet","title":"Fillet 1 edge","value":"R6","status":"refused",' +
  '"reason":"blend failed: radius 6 exceeds the local curvature limit 4.2 at edge 23",' +
  '"detail":"Code: `blend_failed`\\nHint: requested radius 6mm exceeds the local curvature limit at edge 23 — retry with radius ≤ 4.2mm (r_max), or pass edge_ids to blend only the edges that fit at the larger radius."}\n```'

test('server-written rows: steps = the rows (not the echoes), one refused, echoes folded once', () => {
  const lines = asLines([
    { id: 'u1', author: 'user', text: 'Plate 120 × 80 × 16 with four M8 counterbores and R6 rims.' },
    { id: 'e1', author: 'system', text: 'Created **Plate** — 120 × 80 × 16 mm · volume 153600 mm³' },
    { id: 'r1', author: 'agent', text: AUTO_BOX },
    { id: 'e2', author: 'system', text: 'Created **cbore 1/4** — 15 × 15 × 16 mm' },
    { id: 'e3', author: 'system', text: 'Created **cbore 2/4** — 15 × 15 × 16 mm' },
    { id: 'e4', author: 'system', text: 'Created **cbore 3/4** — 15 × 15 × 16 mm' },
    { id: 'e5', author: 'system', text: 'Created **cbore 4/4** — 15 × 15 × 16 mm' },
    { id: 'r2', author: 'agent', text: AUTO_PROGRAM },
    { id: 'r3', author: 'agent', text: AUTO_REFUSED },
    { id: 'a1', author: 'agent', text: 'R6 does not fit the rim; the kernel allows at most 4.2 mm there.' },
  ], 1000)
  for (const id of ['r1', 'r2', 'r3']) {
    assert.ok(isStepOnlyLine(lines.find((l) => l.id === id).text), `${id} is drawn as rows alone`)
  }
  const turns = turnsByFirstLine(lines)
  const turn = [...turns.values()].find((t) => t.lineIds.includes('r3'))
  assert.ok(turn)
  assert.equal(turn.summary.fromRows, true)
  assert.equal(turn.summary.steps, 4, 'box + 2 program rows + the refused fillet; the 5 echoes are not counted again')
  assert.equal(turn.summary.refused, 1, 'the refused row alone: there is no refusal card beside it')
  assert.equal(turn.summary.failed, 0)
  assert.equal(turn.summary.partId, 6)
  const items = boardItems(groupBlackboardLines(lines), turns)
  const logs = items.filter((i) => i.kind === 'log')
  assert.equal(logs.length, 1)
  assert.deepEqual(logs[0].lines.map((l) => l.id), ['e1', 'e2', 'e3', 'e4', 'e5'])
  const ids = drawnIds(items)
  assert.deepEqual([...ids].sort(), lines.map((l) => l.id).sort(), 'every line drawn once')
  assert.deepEqual(turnHeadline(turn.summary).map((w) => w.text).slice(0, 2), ['4 steps', '1 refused'])
})

// ── Round B3: the plan line and the state marks ─────────────────────────

const { PLATE_TURN_PLAN, PLAN_STAGES } = await import('../src/components/dev/blackboard-turn-fixtures.ts')
const { rowKey } = await import('../src/lib/blackboard-plan.ts')
const planStage = (k) => asLines(PLATE_TURN_PLAN.slice(0, PLAN_STAGES[k].lines), 1000)
const sourceOf = (text) => /```roshera:[a-z]+\n([\s\S]*?)```/.exec(text)[1].replace(/\n$/, '')

test('B3: a turn with a plan line fills it from its rows and hides each filled row where it was written', () => {
  const ls = planStage('d')
  const [turn] = [...turnsByFirstLine(ls, null).values()]
  assert.ok(turn.plan, 'the turn has its plan')
  assert.equal(turn.plan.lineId, 'plan-2')
  assert.equal(turn.plan.match.done, 5)
  assert.equal(turn.plan.match.total, 6)
  for (const id of ['plan-4', 'plan-6', 'plan-7', 'plan-9', 'plan-10', 'plan-11', 'plan-12']) {
    const l = ls.find((x) => x.id === id)
    assert.ok(turn.drawnInPlan.has(rowKey(id, sourceOf(l.text))), id)
  }
  const r6 = ls.find((x) => x.id === 'plan-7')
  const state = turn.rows.get(rowKey('plan-7', sourceOf(r6.text)))
  assert.equal(state.mark, 'replaced')
  assert.equal(state.replacedBy, 'R4')
  assert.ok(turnHasHeader(turn))
})

test('B3: the plan is live only while its turn runs', () => {
  const ls = planStage('b')
  const running = [...turnsByFirstLine(ls, null, true).values()][0]
  assert.equal(running.live, true)
  assert.equal(running.plan.match.slots[2].mark, 'ongoing')
  const stopped = [...turnsByFirstLine(ls, null, false).values()][0]
  assert.equal(stopped.live, false)
  assert.equal(stopped.plan.match.slots[2].mark, 'todo')
  // A cancelled turn: the steps it never reached are skipped.
  const cancelled = ls.map((l) => (l.id === 'plan-6' ? { ...l, turnStatus: 'cancelled' } : l))
  const c = [...turnsByFirstLine(cancelled, null, false).values()][0]
  assert.deepEqual(c.plan.match.slots.map((s) => s.mark), ['done', 'done', 'skip', 'skip', 'skip', 'skip'])
})

test('B3: stored turns with no plan get no plan, hide nothing and infer nothing (records)', () => {
  for (const fx of [PLATE_TURN_RECORDED, PLATE_TURN_STEPS]) {
    const ls = asLines(fx, 1000)
    for (const turn of turnsByFirstLine(ls, null, true).values()) {
      assert.equal(turn.plan, null)
      assert.equal(turn.drawnInPlan.size, 0)
      for (const s of turn.rows.values()) assert.ok(!['todo', 'skip', 'replaced'].includes(s.mark), s.mark)
    }
  }
  // The refused R6 of the step-row turn stays refused: without a plan nothing says R4 replaced it.
  const ls = asLines(PLATE_TURN_STEPS, 1000)
  const turn = [...turnsByFirstLine(ls, null).values()][0]
  const r6 = ls.find((l) => l.id === 'new-11')
  assert.equal(turn.rows.get(rowKey('new-11', sourceOf(r6.text))).mark, 'refused')
})

test('B3: a later plan line in the same turn supersedes the earlier one', () => {
  const plan = (steps) => '```roshera:plan\n' + JSON.stringify({ steps }) + '\n```'
  const ls = asLines([
    { id: 'u', author: 'user', text: 'Make a block.' },
    { id: 'p1', author: 'agent', text: plan([{ op: 'box', title: 'Block' }]) },
    { id: 'p2', author: 'agent', text: plan([{ op: 'box', title: 'Block' }, { op: 'fillet', title: 'Round it' }]) },
  ], 1000)
  const turn = [...turnsByFirstLine(ls, null).values()][0]
  assert.equal(turn.plan.lineId, 'p2')
  assert.deepEqual([...turn.supersededPlans], ['p1'])
})

test('B3: the header reads "3 of 6" with a plan, and the plan size before any row', () => {
  const words = (k, live) => {
    const t = [...turnsByFirstLine(planStage(k), null, live).values()][0]
    return turnHeadline(t.summary, t.plan).map((w) => w.text)
  }
  assert.deepEqual(words('a', true), ['0 of 6', 'plan, 6 steps'])
  assert.equal(words('c', true)[0], '3 of 6')
  assert.ok(words('c', true).includes('1 refused'))
  assert.equal(words('d', false)[0], '5 of 6')
  assert.ok(words('d', false).includes('1 question'))
  // No plan: the B1 words, unchanged.
  const t = [...turnsByFirstLine(asLines(PLATE_TURN_STEPS, 1000), null).values()][0]
  assert.equal(turnHeadline(t.summary, t.plan)[0].text, '6 steps')
})

test('B3: a finished turn is not made live again by the next message (only the turn holding the last line runs)', () => {
  const ls = [...planStage('b'), { id: 'next-ask', author: 'user', text: 'Also add a slot.', createdAt: T0 + 99_000, updatedAt: T0 + 99_000 }]
  const turns = [...turnsByFirstLine(ls, null, true).values()]
  assert.equal(turns.length, 1)
  assert.equal(turns[0].live, false, 'the agent is busy with the NEW message, not this turn')
  assert.equal(turns[0].plan.match.slots[2].mark, 'todo', 'no step of the old plan moves')
})

test('B3: a running turn is not called "not checked" before its certificate could arrive', () => {
  const ls = planStage('b')
  const running = [...turnsByFirstLine(ls, null, true).values()][0]
  assert.ok(!running.evidence.marks.some((m) => m.source === 'uncertified'), 'no "not checked" while it runs')
  const settled = [...turnsByFirstLine(ls, null, false).values()][0]
  assert.ok(settled.evidence.marks.some((m) => m.source === 'uncertified'), 'settled without a certificate: says so')
})
