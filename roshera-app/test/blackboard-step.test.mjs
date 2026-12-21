// Run: node --experimental-strip-types --test test/blackboard-step.test.mjs
//
// The Blackboard's step row (round B1, 2026-12-21): one ```roshera:step```
// fence per operation the agent ran -- its icon, a few words, ONE number and
// a status. A row over the set length is refused with the reason, never cut
// short; the MCP side refuses the same row before it is written, from the
// same limit and the same list of operations (checked against its source).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  parseCard,
  CARD_KINDS,
  STEP_OPS,
  STEP_STATUSES,
  STEP_TITLE_MAX,
  stepTitleLength,
  stepTitleParts,
} from '../src/lib/blackboard-cards.ts'
import { cardsInText, cardVerdict, lineVerdict } from '../src/lib/blackboard-line-state.ts'
import { isStructuredPayload } from '../src/lib/card-payload.ts'

const here = dirname(fileURLToPath(import.meta.url))
const FENCE = '```'
const step = (payload) => `${FENCE}roshera:step\n${JSON.stringify(payload)}\n${FENCE}`

test('step is a card kind the board renders', () => {
  assert.ok(CARD_KINDS.includes('step'))
})

test('a step row parses: op, title, one value, status', () => {
  const r = parseCard('step', JSON.stringify({ op: 'hole', title: 'Hole ×4 counterbored M8', value: 'Ø15 × 8.6', status: 'done' }))
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.card.card.op, 'hole')
  assert.equal(r.card.card.status, 'done')
})

test('a refused step carries its one-line reason and an optional step number', () => {
  const r = parseCard(
    'step',
    JSON.stringify({ op: 'fillet', title: 'Fillet 4 bore rims', value: 'R6', status: 'refused', reason: 'R6 is above the 4.2 mm limit at the rim.', sequence: 12 }),
  )
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.card.card.sequence, 12)
})

test('a row longer than the limit is refused with the count, never cut short', () => {
  const title = 'Fillet every outside edge of the mounting plate top'
  const r = parseCard('step', JSON.stringify({ op: 'fillet', title, value: 'R5', status: 'done' }))
  assert.equal(r.ok, false)
  assert.match(r.error, new RegExp(`at most ${STEP_TITLE_MAX}`))
  assert.match(r.error, new RegExp(String(stepTitleLength(title, 'R5'))))
})

test('the limit counts characters as read, title and value together', () => {
  assert.equal(STEP_TITLE_MAX, 48)
  assert.equal(stepTitleLength('Hole ×4', 'Ø15'), 'Hole ×4'.length + 1 + 3)
  assert.equal(stepTitleLength('Plate'), 5)
  const exactly = 'x'.repeat(STEP_TITLE_MAX)
  assert.equal(parseCard('step', JSON.stringify({ op: 'box', title: exactly, status: 'done' })).ok, true)
  assert.equal(parseCard('step', JSON.stringify({ op: 'box', title: exactly + 'y', status: 'done' })).ok, false)
})

test('an unknown operation or status is refused, not guessed', () => {
  assert.equal(parseCard('step', JSON.stringify({ op: 'weld', title: 'Weld', status: 'done' })).ok, false)
  assert.equal(parseCard('step', JSON.stringify({ op: 'box', title: 'Box', status: 'ok' })).ok, false)
})

test('a reason is one line', () => {
  const r = parseCard('step', JSON.stringify({ op: 'fillet', title: 'Fillet', status: 'refused', reason: 'a\nb' }))
  assert.equal(r.ok, false)
})

test('the verb and the object are split for the row: "Hole ×4" bold, the rest quiet', () => {
  assert.deepEqual(stepTitleParts('Hole ×4 counterbored M8'), { verb: 'Hole ×4', object: 'counterbored M8' })
  assert.deepEqual(stepTitleParts('Fillet 4 bore rims'), { verb: 'Fillet', object: '4 bore rims' })
  assert.deepEqual(stepTitleParts('Plate'), { verb: 'Plate', object: '' })
})

test('a step is a structured payload, and not a certificate: it colours no marker', () => {
  const text = step({ op: 'check', title: 'Check closed solid', value: '144 853 mm³', status: 'done' })
  assert.equal(isStructuredPayload('step', JSON.stringify({ op: 'box' })), true)
  const cards = cardsInText(text)
  assert.equal(cards.length, 1)
  assert.equal(cardVerdict(cards[0]), null)
  assert.equal(lineVerdict(text), null)
})

test('the MCP tool refuses from the same limit and the same operations', () => {
  const mcp = readFileSync(join(here, '..', '..', 'roshera-mcp', 'src', 'tools', 'blackboard.ts'), 'utf8')
  assert.match(mcp, new RegExp(`STEP_TITLE_MAX = ${STEP_TITLE_MAX}\\b`))
  const ops = /STEP_OPS = \[([^\]]*)\]/.exec(mcp)
  assert.ok(ops, 'the MCP source lists the step operations')
  assert.deepEqual(ops[1].match(/"[a-z-]+"/g).map((s) => s.slice(1, -1)), [...STEP_OPS])
  const statuses = /STEP_STATUSES = \[([^\]]*)\]/.exec(mcp)
  assert.ok(statuses, 'the MCP source lists the step statuses')
  assert.deepEqual(statuses[1].match(/"[a-z]+"/g).map((s) => s.slice(1, -1)), [...STEP_STATUSES])
})
