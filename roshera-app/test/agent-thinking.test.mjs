/**
 * The agent's reasoning is shown while it thinks, and the silence is shown
 * when it does not say (CADGenBench 101 in the app, 2026-12-04: a turn whose
 * first tool call came 2 min 42 s in showed only "Polishing… · 2 ops").
 *
 * Run: node --experimental-strip-types --test test/agent-thinking.test.mjs
 */
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const { NO_THINKING, reduceThinking, thinkingLine, spokenElapsed, joinThought } = await import(
  '../src/lib/agent-thinking.ts'
)

const here = dirname(fileURLToPath(import.meta.url))
const read = (rel) => readFileSync(join(here, '..', 'src', rel), 'utf8')

const thought = (text) => ({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text } })
const message = (text) => ({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } })

test('thought chunks build the thinking as they arrive; other updates leave it alone', () => {
  let s = NO_THINKING
  s = reduceThinking(s, thought('The base is a D-plate: a'))
  s = reduceThinking(s, thought(' 200 mm circle cut by flats at y = ±54.'))
  s = reduceThinking(s, thought('Next I check the ledge.'))
  assert.equal(s.thought, 'The base is a D-plate: a 200 mm circle cut by flats at y = ±54.\nNext I check the ledge.')
  const same = reduceThinking(s, { sessionUpdate: 'usage_update', used: 10, size: 100 })
  assert.equal(same, s, 'an unrelated update returns the same state')
  assert.equal(reduceThinking(s, thought('')), s, 'an empty chunk changes nothing')
})

test('a tool call and the first reply text are counted', () => {
  let s = reduceThinking(NO_THINKING, { sessionUpdate: 'tool_call', toolCallId: 't1' })
  assert.equal(s.toolCalls, 1)
  assert.equal(s.replied, false)
  s = reduceThinking(s, message('Building the base.'))
  assert.equal(s.replied, true)
  assert.equal(s.thought, '', 'a reply chunk is never thinking')
})

test('while the reasoning streams, the row is a collapsible "thinking" line with its newest line', () => {
  const s = reduceThinking(reduceThinking(NO_THINKING, thought('Reading the drawing.')), thought('Four R12 bosses sit on the flats.'))
  const row = thinkingLine(s, 130_000, 0)
  assert.equal(row.kind, 'thought')
  assert.equal(row.label, 'thinking · 2 min 10 s')
  assert.equal(row.latest, 'Four R12 bosses sit on the flats.')
  assert.equal(row.full, 'Reading the drawing.\nFour R12 bosses sit on the flats.')
})

test('with no reasoning on the stream, the silence is the line: elapsed time, no tool calls yet', () => {
  const row = thinkingLine(NO_THINKING, 130_000, 0)
  assert.deepEqual(row, { kind: 'silent', label: 'thinking · 2 min 10 s, no tool calls yet' })
})

test('the silent line goes once anything visible happens', () => {
  assert.equal(thinkingLine(NO_THINKING, 5_000, 2), null, 'kernel operations served for the turn are tool calls the person sees')
  assert.equal(thinkingLine({ ...NO_THINKING, toolCalls: 1 }, 5_000, 0), null)
  assert.equal(thinkingLine({ ...NO_THINKING, replied: true }, 5_000, 0), null)
})

test('elapsed time is said in words', () => {
  assert.equal(spokenElapsed(0), '0 s')
  assert.equal(spokenElapsed(42_400), '42 s')
  assert.equal(spokenElapsed(120_000), '2 min')
  assert.equal(spokenElapsed(162_000), '2 min 42 s')
  assert.equal(joinThought('a 5 mm', ' fillet'), 'a 5 mm fillet')
})

test('the wiring: thought chunks drive the thinking row and are never joined into the persisted reply', () => {
  const src = read('lib/acp-blackboard.ts')
  assert.match(src, /reduceThinking\(b\.turnThinking, update/, 'every update passes through the thinking reducer')
  const from = src.indexOf("case 'agent_thought_chunk':")
  const to = src.indexOf("case 'agent_message_chunk':")
  assert.ok(from > 0 && to > from, 'the thought case comes first, on its own')
  const thoughtCase = src.slice(from, to).replace(/\/\/[^\r\n]*/g, '')
  assert.match(thoughtCase, /^case 'agent_thought_chunk':\s*return\s*$/, 'a thought chunk returns before the reply path')
  assert.doesNotMatch(
    src,
    /case 'agent_message_chunk':\s*case 'agent_thought_chunk':|case 'agent_thought_chunk':\s*case 'agent_message_chunk':/,
    'thought and message chunks no longer share the reply branch',
  )
})

test('the store keeps the thinking out of the notebook: reset per turn, dropped at the end, never persisted', () => {
  const src = read('stores/blackboard-store.ts')
  assert.match(src, /turnThinking: v && s\.isProcessing \? s\.turnThinking : NO_THINKING/)
  assert.match(src, /setTurnThinking: \(thinking\) => set\(\{ turnThinking: thinking \}\)/, 'no persist() on the thinking setter')
})

test('the status row: "writing the reply" only once reply text arrived; the silent label otherwise', () => {
  const src = read('components/panels/TurnStatusLine.tsx')
  assert.match(src, /thinkingLine\(thinking, elapsed, opCount\)/)
  assert.match(src, /thinking\.replied\s*\?\s*'writing the reply'/)
  assert.match(src, /think\?\.kind === 'silent'\s*\?\s*think\.label/)
  assert.match(src, /aria-expanded=\{thinkingOpen\}/, 'the thinking line is collapsible')
  assert.doesNotMatch(src, /streamingLineId !== null/, 'an empty reply line no longer reads as "writing the reply"')
})
