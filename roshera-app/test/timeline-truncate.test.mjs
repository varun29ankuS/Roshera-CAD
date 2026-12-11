// Run: node --experimental-strip-types --test test/timeline-truncate.test.mjs
//
// Timeline debugging (2026-12-11, Varun: "the timeline is still iffy ...
// loaded with bugs"). "Delete from here" / "Delete after here" on the history
// strip never worked and said nothing: the request named no branch, so the
// server cut MAIN (a step on another branch is not found there), and main is
// protected; every failure went to the console only.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { truncateRequestBody } from '../src/lib/timeline-events.ts'

const here = dirname(fileURLToPath(import.meta.url))
const timelineSource = readFileSync(join(here, '../src/components/panels/Timeline.tsx'), 'utf8')

test('a delete names the branch the strip shows', () => {
  const body = truncateRequestBody('s-1', 'e-9', 'from_here', 'b-42')
  assert.deepEqual(body, { session_id: 's-1', event_id: 'e-9', mode: 'from_here', branch_id: 'b-42' })
})

test('the strip deletes on its own branch and shows a refusal on screen', () => {
  const start = timelineSource.indexOf('onTruncate={async (mode) => {')
  assert.ok(start > 0, 'the truncate handler is where the strip wires it')
  const handler = timelineSource.slice(start, timelineSource.indexOf('/>', start))
  assert.match(handler, /truncateRequestBody\([^)]*activeBranchId\)/, 'the request names the active branch')
  assert.match(handler, /refusalMessage\(/, 'a refused delete reads the server refusal')
  assert.match(handler, /flashActionError\(/, 'and shows it on screen, not only in the console')
  assert.doesNotMatch(
    handler,
    /branch_id: MAIN_BRANCH_ID/,
    'a delete on a branch keeps the person on that branch (it no longer cuts main behind them)',
  )
})
