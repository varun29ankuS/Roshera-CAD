// Run: node --experimental-strip-types --test test/timeline-merge.test.mjs
//
// Timeline debugging (2026-12-11). "Merge into main" asked for a fast-forward
// merge only: once main had a step of its own, every merge was refused and the
// dialog suggested squashing (which the server does not implement). It then
// switched recording to main itself, rebuilding the model a second time.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { mergeRequestBody, mergeLiveModelNote } from '../src/lib/timeline-events.ts'

const here = dirname(fileURLToPath(import.meta.url))
const timeline = readFileSync(join(here, '../src/components/panels/Timeline.tsx'), 'utf8')
const merge = timeline.slice(timeline.indexOf('const handleMerge = async'), timeline.indexOf('const activeBranch = branches.find'))

test('a merge is three-way, so a branch merges after main moved on', () => {
  assert.deepEqual(mergeRequestBody(), { target: 'main', strategy: 'three-way' })
})

test('a model the merge could not rebuild is said', () => {
  assert.equal(mergeLiveModelNote({ live_model: 'rebuilt' }), null)
  assert.equal(mergeLiveModelNote({ live_model: 'unchanged' }), null)
  assert.match(
    mergeLiveModelNote({ live_model: 'not_rebuilt', live_model_refusal: { error: 'step 7 failed' } }),
    /not rebuilt: step 7 failed/,
  )
})

test('the strip merges with that body, shows a refusal, and takes the server\'s branch', () => {
  assert.match(merge, /JSON\.stringify\(mergeRequestBody\(\)\)/)
  assert.doesNotMatch(merge, /fast-forward/, 'no fast-forward-only request')
  assert.doesNotMatch(merge, /squash/i, 'no advice to squash')
  assert.match(merge, /refusalMessage\(/, 'a refusal is shown in its own words')
  assert.doesNotMatch(merge, /\/api\/branches\/active/, 'no second switch: the server moved recording')
  assert.match(merge, /syncActiveBranch\(\)/)
})
