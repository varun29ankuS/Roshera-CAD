// A failed agent turn must say WHY in the provider's own words. Seen live
// 2026-12-04: the model provider's safety system declined a turn, goose sent
// `{code: -32603, message: "Ran into this error: ... safeguards flagged this
// message ... Request ID: req_...", data: {reason: "turn_failed"}}`, and the
// Blackboard showed only a refusal card reading "turn_failed" -- the
// provider's words and the request id were thrown away.
//
// Run: node --experimental-strip-types --test test/turn-failure.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { providerSafetyRefusal, verbatimTurnError } from '../src/lib/turn-failure.ts'

const src = (rel) => readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'src', rel), 'utf8')

const LIVE =
  'Ran into this error: Request failed: Claude CLI error: API Error: Opus 5.5\'s safeguards flagged this message ' +
  '(https://www.anthropic.com/legal/aup). This sometimes happens with safe, normal conversations. Claude Code ' +
  "can't respond to this message with Opus 5.5.\n\nTry rephrasing the request in a new session or change your model." +
  '\n\nDetails: `[reasoning_extraction]`\n\nRequest ID: req_011ChgZu833nSTz4ZyUAHvPN'

test('a provider safety refusal is named as one, with the provider words and the request id', () => {
  const t = providerSafetyRefusal(LIVE)
  assert.ok(t, 'the live safeguard message is recognised')
  assert.match(t, /safety/i)
  assert.match(t, /not a Roshera/i)
  assert.match(t, /req_011ChgZu833nSTz4ZyUAHvPN/, 'the request id survives')
  assert.match(t, /reasoning_extraction/, 'the provider detail survives verbatim')
})

test('other failures are not called safety refusals', () => {
  for (const d of [
    'connection reset by peer',
    'Internal error',
    'model does not support image input',
    'Kernel refused: boolean operands meet tangentially',
    'refused: the request was refused by the policy engine (Cedar)',
  ]) {
    assert.equal(providerSafetyRefusal(d), null, d)
  }
})

test('the verbatim error keeps a real message and drops the bare JSON-RPC class', () => {
  assert.equal(verbatimTurnError('Internal error'), null)
  assert.equal(verbatimTurnError(''), null)
  assert.equal(verbatimTurnError('  '), null)
  assert.equal(verbatimTurnError(LIVE), LIVE)
})

test('describeAcpTurnFailure checks for a safety refusal before the refusal card swallows the message', () => {
  const s = src('lib/acp-blackboard.ts')
  const fn = s.slice(s.indexOf('function describeAcpTurnFailure'))
  const safety = fn.indexOf('providerSafetyRefusal(')
  const fence = fn.indexOf("fenceIfValid('refusal'")
  assert.ok(safety > 0, 'describeAcpTurnFailure calls providerSafetyRefusal')
  assert.ok(safety < fence, 'the safety check runs before the refusal-card fence')
  assert.match(fn.slice(fence, fence + 600), /verbatimTurnError\(/, 'the refusal card keeps the verbatim message')
})
