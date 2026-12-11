// Run: node --experimental-strip-types --test test/timeline-history-window.test.mjs
//
// Timeline debugging (2026-12-11). The history strip asked for its branch's
// history with no paging, and the server's default page is the FIRST 100
// steps: on a longer history the strip never showed the latest work (a
// 569-step document showed steps 1..100), and on a branch forked after step
// 100 it showed nothing. It now reads the NEWEST steps and says how many
// earlier ones it is not showing.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { HISTORY_WINDOW, historyUrl, earlierStepsLabel } from '../src/lib/timeline-events.ts'

const here = dirname(fileURLToPath(import.meta.url))
const timeline = readFileSync(join(here, '../src/components/panels/Timeline.tsx'), 'utf8')

test('the strip reads the newest steps of its branch', () => {
  assert.equal(historyUrl('b-1'), `/api/timeline/history/b-1?tail=${HISTORY_WINDOW}`)
  assert.ok(HISTORY_WINDOW >= 100, 'at least the old page size')
})

test('steps left out are said, never silently dropped', () => {
  assert.equal(earlierStepsLabel(0), null)
  assert.equal(earlierStepsLabel(undefined), null)
  assert.equal(earlierStepsLabel(1), '1 earlier step')
  assert.equal(earlierStepsLabel(269), '269 earlier steps')
})

test('the strip fetches through historyUrl and shows the earlier count', () => {
  const start = timeline.indexOf('const fetchHistory = useCallback(')
  const fetchBody = timeline.slice(start, timeline.indexOf('}, [previewMode', start))
  assert.match(fetchBody, /historyUrl\(activeBranchId\)/, 'the newest steps of the active branch')
  assert.match(fetchBody, /earlier/, 'reads how many came before')
  assert.match(timeline, /earlierStepsLabel\(/, 'and shows it')
})
