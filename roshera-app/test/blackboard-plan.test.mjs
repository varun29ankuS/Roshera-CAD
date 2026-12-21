// Run: node --experimental-strip-types --test test/blackboard-plan.test.mjs
//
// Blackboard round B3 (2026-12-21), Varun's decision 5: the agent states its
// plan as ONE plan line; its steps show dashed and fill as the server's step
// rows arrive; right-click edits change the plan line and tell the agent.
// These pin the plan card, the matching of rows to plan steps (per fence, not
// per line), and the edits.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { parseCard, CARD_KINDS, STEP_TITLE_MAX } = await import('../src/lib/blackboard-cards.ts')
const { workRowsOf, matchPlan, editPlan, planEditMessage, replacePlanFence, firstOpenSlot } = await import('../src/lib/blackboard-plan.ts')
const { PLATE_PLAN, PLATE_TURN_PLAN, PLAN_STAGES } = await import('../src/components/dev/blackboard-turn-fixtures.ts')

const T0 = Date.UTC(2026, 11, 21, 9, 30, 0)
const lines = (fx) => fx.map((l, i) => ({ ...l, createdAt: T0 + i * 1000, updatedAt: T0 + i * 1000 }))
const stage = (k) => lines(PLATE_TURN_PLAN.slice(0, PLAN_STAGES[k].lines))
const planOf = () => {
  const r = parseCard('plan', JSON.stringify(PLATE_PLAN))
  assert.ok(r.ok, r.ok ? '' : r.error)
  return r.card.card
}
const match = (k, opts = {}) => {
  const ls = stage(k)
  return matchPlan(planOf(), workRowsOf(ls, 'plan-2'), { live: PLAN_STAGES[k].live, cancelled: false, ...opts })
}
const marks = (m) => m.slots.map((s) => s.mark)

// ── The plan card ─────────────────────────────────────────────────────

test('plan is a card kind, and a plan is a list of steps an engineer reads at a glance', () => {
  assert.ok(CARD_KINDS.includes('plan'))
  assert.ok(planOf().steps.length === 6)
  const bad = (body) => {
    const r = parseCard('plan', JSON.stringify(body))
    assert.equal(r.ok, false, JSON.stringify(body))
    return r.error
  }
  bad({ steps: [] })
  bad({ steps: [{ op: 'weld', title: 'Weld the bracket' }] })
  bad({ steps: [{ op: 'box', title: '' }] })
  assert.match(bad({ steps: [{ op: 'box', title: 'x'.repeat(STEP_TITLE_MAX), value: '12' }] }), /at most 48/)
  bad({ steps: Array.from({ length: 13 }, (_, i) => ({ op: 'box', title: `Box ${i}` })) })
  // `ask` (a question) and `check` (a certificate) are plan steps too.
  const ok = parseCard('plan', JSON.stringify({ steps: [{ op: 'ask', title: 'Ask which steel' }, { op: 'check', title: 'Check it' }] }))
  assert.ok(ok.ok)
})

// ── Matching: states.html part 2, the four stills ─────────────────────

test('(a) the plan is stated: every step dashed; the first is the one running', () => {
  const m = match('a')
  assert.deepEqual(marks(m), ['ongoing', 'todo', 'todo', 'todo', 'todo', 'todo'])
  assert.equal(m.done, 0)
  assert.equal(m.total, 6)
  const settled = match('a', { live: false })
  assert.deepEqual(marks(settled), ['todo', 'todo', 'todo', 'todo', 'todo', 'todo'])
})

test('(b) mid-way: plate and holes done, the R6 fillet ongoing, 2 of 6', () => {
  const m = match('b')
  assert.deepEqual(marks(m), ['done', 'done', 'ongoing', 'todo', 'todo', 'todo'])
  assert.equal(m.done, 2)
  assert.equal(m.slots[1].row.title, 'Hole ×4', 'the hole row fills the hole step by its op')
})

test('(c) R6 refused then re-run at R4: one slot, the R6 row replaced, 3 of 6', () => {
  const m = match('c')
  assert.deepEqual(marks(m), ['done', 'done', 'done', 'ongoing', 'todo', 'todo'])
  assert.equal(m.done, 3)
  const slot = m.slots[2]
  assert.equal(slot.row.value, 'R4')
  assert.deepEqual(slot.replaced.map((r) => r.value), ['R6'])
  const r6 = slot.replaced[0]
  assert.equal(m.replacedBy.get(r6.key).value, 'R4')
})

test('(d) finished: the check is the green stamp, the question waits on you, 5 of 6', () => {
  const m = match('d')
  assert.deepEqual(marks(m), ['done', 'done', 'done', 'done', 'cert', 'wait'])
  assert.equal(m.done, 5)
  assert.equal(m.total, 6)
})

test('every matched fence is drawn in its slot exactly once; echoes and prose are not rows', () => {
  const ls = stage('d')
  const rows = workRowsOf(ls, 'plan-2')
  assert.deepEqual(rows.map((r) => r.lineId), ['plan-4', 'plan-6', 'plan-7', 'plan-9', 'plan-10', 'plan-11', 'plan-12'])
  const m = matchPlan(planOf(), rows, { live: false, cancelled: false })
  const drawn = m.slots.flatMap((s) => [...s.replaced, ...(s.row ? [s.row] : [])]).map((r) => r.key)
  assert.equal(new Set(drawn).size, drawn.length, 'no fence drawn twice')
  assert.deepEqual([...m.inSlot.keys()].sort(), [...drawn].sort())
  assert.equal(drawn.length, rows.length, 'every row of this turn found its step')
})

test('a row whose value is another step\'s value goes to that step, not to the refused one', () => {
  // R5 (the corners) arrives BEFORE the R6 retry: it must fill the corners,
  // and the later R4 still replaces R6.
  const ls = stage('d')
  const order = ['plan-1', 'plan-2', 'plan-3', 'plan-4', 'plan-5', 'plan-6', 'plan-7', 'plan-10', 'plan-9']
  const re = order.map((id) => ls.find((l) => l.id === id))
  const m = matchPlan(planOf(), workRowsOf(re, 'plan-2'), { live: false, cancelled: false })
  assert.equal(m.slots[3].row.value, 'R5')
  assert.equal(m.slots[2].row.value, 'R4')
  assert.deepEqual(m.slots[2].replaced.map((r) => r.value), ['R6'])
})

test('a retry replaces a refused row only when it is the same operation on the same thing', () => {
  const plan = { steps: [{ op: 'fillet', title: 'Fillet rims' }, { op: 'fillet', title: 'Fillet corners' }] }
  const row = (id, body) => ({ id, author: 'agent', text: '```roshera:step\n' + JSON.stringify(body) + '\n```', createdAt: 0, updatedAt: 0 })
  const ls = [
    { id: 'p', author: 'agent', text: '```roshera:plan\n' + JSON.stringify(plan) + '\n```', createdAt: 0, updatedAt: 0 },
    row('r1', { op: 'fillet', title: 'Fillet 4 edges', value: 'R6', status: 'refused', reason: 'too big' }),
    row('r2', { op: 'fillet', title: 'Fillet 2 edges', value: 'R5', status: 'done' }),
  ]
  const m = matchPlan(plan, workRowsOf(ls, 'p'), { live: false, cancelled: false })
  assert.deepEqual(marks(m), ['refused', 'done'], 'two edges is not a retry of four: the corners step')
  assert.equal(m.replacedBy.size, 0)
})

test('rows written before the plan line, and rows no step names, stay where they are', () => {
  const plan = { steps: [{ op: 'hole', title: 'Hole ×4' }] }
  const row = (id, body) => ({ id, author: 'agent', text: '```roshera:step\n' + JSON.stringify(body) + '\n```', createdAt: 0, updatedAt: 0 })
  const ls = [
    row('before', { op: 'hole', title: 'Hole ×2', status: 'done' }),
    { id: 'p', author: 'agent', text: '```roshera:plan\n' + JSON.stringify(plan) + '\n```', createdAt: 0, updatedAt: 0 },
    row('extra', { op: 'shell', title: 'Shell', value: 'wall 2', status: 'done' }),
  ]
  const rows = workRowsOf(ls, 'p')
  assert.deepEqual(rows.map((r) => r.lineId), ['extra'])
  const m = matchPlan(plan, rows, { live: false, cancelled: false })
  assert.deepEqual(marks(m), ['todo'])
  assert.equal(m.inSlot.size, 0, 'the shell row is not drawn in the plan')
})

test('a line holding several rows (a program) fills several steps', () => {
  const plan = { steps: [{ op: 'box', title: 'Block' }, { op: 'hole', title: 'Hole' }, { op: 'fillet', title: 'Round' }] }
  const step = (b) => '```roshera:step\n' + JSON.stringify(b) + '\n```'
  const ls = [
    { id: 'p', author: 'agent', text: '```roshera:plan\n' + JSON.stringify(plan) + '\n```', createdAt: 0, updatedAt: 0 },
    { id: 'prog', author: 'agent', text: step({ op: 'box', title: 'Box', status: 'done' }) + '\n' + step({ op: 'hole', title: 'Hole', status: 'unchecked' }), createdAt: 0, updatedAt: 0 },
  ]
  const m = matchPlan(plan, workRowsOf(ls, 'p'), { live: false, cancelled: false })
  assert.deepEqual(marks(m), ['done', 'done', 'todo'], 'unchecked is a done dot')
})

test('a cancelled turn turns the steps it never reached to skipped; a settled one leaves them dashed', () => {
  assert.deepEqual(marks(match('b', { live: false, cancelled: true })), ['done', 'done', 'skip', 'skip', 'skip', 'skip'])
  assert.deepEqual(marks(match('b', { live: false })), ['done', 'done', 'todo', 'todo', 'todo', 'todo'])
})

test('a step the engineer skipped shows the dash and is not counted; the agent running it anyway fills it', () => {
  const plan = planOf()
  plan.steps[3] = { ...plan.steps[3], skip: true }
  const m = matchPlan(plan, workRowsOf(stage('c'), 'plan-2'), { live: true, cancelled: false })
  assert.deepEqual(marks(m), ['done', 'done', 'done', 'skip', 'ongoing', 'todo'])
  assert.equal(m.total, 5)
  const all = matchPlan(plan, workRowsOf(stage('d'), 'plan-2'), { live: false, cancelled: false })
  assert.equal(all.slots[3].mark, 'done')
})

// ── Edits from the right-click menu ───────────────────────────────────

test('do this next moves the step to the first open place and un-skips it', () => {
  const plan = planOf()
  const m = match('b')
  assert.equal(firstOpenSlot(m), 2)
  const next = editPlan(plan, 4, 'next', firstOpenSlot(m))
  assert.deepEqual(next.steps.map((s) => s.title), ['Plate block', 'Hole ×4 counterbored M8', 'Check closed solid', 'Fillet 4 bore rims', 'Fillet 4 corners', 'Ask clearance class, M8 holes'])
  assert.equal(editPlan(plan, 2, 'next', 2), null, 'already next: nothing to change')
  // A skipped step BEFORE the first open one: put back, right where the work goes on.
  const skipped = editPlan(plan, 3, 'skip', 0)
  const sm = matchPlan(skipped, workRowsOf(stage('c'), 'plan-2'), { live: true, cancelled: false })
  assert.equal(firstOpenSlot(sm), 4)
  const back = editPlan(skipped, 3, 'next', firstOpenSlot(sm))
  assert.deepEqual(back.steps.map((s) => s.title), plan.steps.map((s) => s.title), 'it stays the next step to do')
  assert.equal(back.steps[3].skip, undefined)
  assert.match(planEditMessage(plan, 4, 'next'), /^Plan change: do "Check closed solid" next\./)
})

test('skip, put back, move up, move down and remove each change exactly one thing', () => {
  const plan = planOf()
  const skipped = editPlan(plan, 3, 'skip', 0)
  assert.equal(skipped.steps[3].skip, true)
  assert.equal(skipped.steps.length, 6)
  assert.equal(editPlan(skipped, 3, 'unskip', 0).steps[3].skip, undefined)
  assert.deepEqual(editPlan(plan, 3, 'up', 0).steps.map((s) => s.value ?? s.op).slice(2, 4), ['R5', 'R6'])
  assert.deepEqual(editPlan(plan, 2, 'down', 0).steps.map((s) => s.value ?? s.op).slice(2, 4), ['R5', 'R6'])
  assert.equal(editPlan(plan, 0, 'up', 0), null)
  assert.equal(editPlan(plan, 5, 'down', 0), null)
  const removed = editPlan(plan, 3, 'remove', 0)
  assert.equal(removed.steps.length, 5)
  assert.ok(!removed.steps.some((s) => s.value === 'R5'))
  assert.equal(editPlan({ steps: [plan.steps[0]] }, 0, 'remove', 0), null, 'a plan keeps at least one step')
  assert.equal(plan.steps.length, 6, 'the plan given is never changed in place')
  for (const e of ['skip', 'unskip', 'up', 'down', 'remove']) assert.match(planEditMessage(plan, 3, e), /^Plan change: .*"Fillet 4 corners R5"/)
})

test('an edit rewrites only the plan fence it was drawn from', () => {
  const text = PLATE_TURN_PLAN[1].text
  const source = JSON.stringify(PLATE_PLAN)
  const next = editPlan(planOf(), 3, 'skip', 0)
  const out = replacePlanFence(text, source, next)
  assert.ok(out.startsWith('Plan: the plate'), 'the prose is kept')
  assert.ok(out.includes('"skip":true'))
  assert.equal(replacePlanFence(text, '{"steps":[]}', next), null, 'a fence not found verbatim is never guessed')
})

test('a line keeps everything but the rows its plan draws (the record itself is never changed)', async () => {
  const { withoutRows, rowKey: key } = await import('../src/lib/blackboard-plan.ts')
  const step = (b) => '```roshera:step\n' + JSON.stringify(b) + '\n```'
  const a = { op: 'box', title: 'Box', status: 'done' }
  const b = { op: 'hole', title: 'Hole', status: 'done' }
  const text = `Made the block.\n\n${step(a)}\n${step(b)}`
  const hidden = new Set([key('L', JSON.stringify(a))])
  const out = withoutRows(text, 'L', hidden)
  assert.ok(out.startsWith('Made the block.'))
  assert.ok(!out.includes('"Box"'), 'the drawn row is taken out')
  assert.ok(out.includes('"Hole"'), 'the other row stays')
  assert.equal(withoutRows(text, 'OTHER', hidden), text, 'keys are per line')
  assert.equal(withoutRows(step(a), 'L', hidden), '')
})

test('a filled step keeps the row\'s checked verb and value; the plan names what it acted on', async () => {
  const { planObjectWords } = await import('../src/lib/blackboard-plan.ts')
  // The plan's own verb differs from the operation's: its whole title names the thing.
  assert.equal(planObjectWords({ op: 'box', title: 'Plate block', value: '120 × 80 × 16' }, 'Box'), 'plate block')
  // Same verb: the plan's object words.
  assert.equal(planObjectWords({ op: 'fillet', title: 'Fillet 4 bore rims', value: 'R6' }, 'Fillet 4 edges'), '4 bore rims')
  assert.equal(planObjectWords({ op: 'hole', title: 'Hole ×4 counterbored M8' }, 'Hole ×4'), 'counterbored M8')
  // No object words: nothing to add.
  assert.equal(planObjectWords({ op: 'shell', title: 'Shell' }, 'Shell'), null)
})
