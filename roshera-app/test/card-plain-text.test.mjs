// Run: node --experimental-strip-types --test test/card-plain-text.test.mjs
//
// Found rehearsing the aerospace video (2026-11-19): the agent's GD&T result
// arrived in a `roshera:fcf` card as a readable line ("⌖ 0.10mm A B -> IN SPEC
// ...") and the Blackboard printed "roshera:fcf payload failed validation --
// Unexpected token '⌖' ... is not valid JSON" above it. A card whose payload
// is plain text is shown as that text; only a payload that IS structured
// data and fails its schema says so.
//
// 2026-12-21 (Blackboard round B1): that gate only knew JSON, so every
// `roshera:choices` card -- YAML, as `ask_choice` writes it -- was shown as raw
// text with no buttons, from 11-19 on. The gate is now told the card kind.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isStructuredPayload } from '../src/lib/card-payload.ts'
import { parseCard } from '../src/lib/blackboard-cards.ts'

const here = dirname(fileURLToPath(import.meta.url))

test('JSON payloads are structured; a readable line is not', () => {
  assert.equal(isStructuredPayload('fcf', '{"kind":"fcf"}'), true)
  assert.equal(isStructuredPayload('fcf', '  [1, 2]'), true)
  assert.equal(isStructuredPayload('fcf', '⌖ 0.10mm A B → IN SPEC (measured 0.00mm)'), false)
  assert.equal(isStructuredPayload('fcf', ''), false)
})

// The exact body `ask_choice` (roshera-mcp/src/tools/blackboard.ts,
// buildChoicesFence) writes: JSON-quoted scalars inside YAML.
const ASK_CHOICE_BODY = [
  'question: "Which clearance class for the M8 holes?"',
  'options:',
  '  - value: "close"',
  '    label: "Close (H12) - 9.0 mm"',
  '    detail: "tighter location, less assembly slop"',
  '  - value: "medium"',
  '    label: "Medium (H13) - 10.0 mm"',
].join('\n')

// The gallery's hand-written form (BlackboardFixtures.tsx CHOICES_OPEN).
const FIXTURE_BODY = [
  'question: Which clearance class for the M8 holes?',
  'options:',
  '  - value: close',
  '    label: Close (H12) - 9.0 mm',
  '  - value: free',
  '    label: Free (H14) - 10.5 mm',
].join('\n')

test('a choices card written by ask_choice is structured and becomes buttons', () => {
  assert.equal(isStructuredPayload('choices', ASK_CHOICE_BODY), true)
  const r = parseCard('choices', ASK_CHOICE_BODY)
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  assert.equal(r.card.card.options.length, 2)
})

test('a hand-written YAML choices card is structured too', () => {
  assert.equal(isStructuredPayload('choices', FIXTURE_BODY), true)
})

test('a malformed choices card still reaches the schema and shows its error', () => {
  const body = 'question: Which clearance class?\noptions: []'
  assert.equal(isStructuredPayload('choices', body), true)
  const r = parseCard('choices', body)
  assert.equal(r.ok, false)
  assert.match(r.error, /options/)
})

test('the card shows plain text without a validation error', () => {
  const src = readFileSync(join(here, '..', 'src', 'components', 'panels', 'cards', 'CardRenderer.tsx'), 'utf8')
  const at = src.indexOf('isStructuredPayload(kind, ')
  assert.ok(at > 0, 'the renderer asks whether the payload is data, for this card kind')
  assert.ok(at < src.indexOf('payload failed validation'), 'before it would report a validation failure')
})
