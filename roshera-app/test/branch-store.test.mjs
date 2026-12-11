// Run: node --experimental-strip-types --test test/branch-store.test.mjs
//
// Timeline debugging (2026-12-11). The active branch lived in the history
// strip alone; the part tree, the status bar and the blackboard read `main`.
// After a switch the strip showed the branch and the tree still showed main.
// Now one store holds the branch the model is on, seeded from the server.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { recordingBranchFrom, MAIN_BRANCH_ID } from '../src/stores/branch-store.ts'

const here = dirname(fileURLToPath(import.meta.url))
const src = join(here, '../src')
const read = (p) => readFileSync(join(src, p), 'utf8')

function sources(dir) {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name)
    if (statSync(p).isDirectory()) return sources(p)
    return /\.(ts|tsx)$/.test(name) ? [p] : []
  })
}

test('the server answer names the recording branch', () => {
  assert.equal(recordingBranchFrom({ branch_id: 'b-1' }), 'b-1')
  assert.equal(recordingBranchFrom({ branch_id: '' }), null)
  assert.equal(recordingBranchFrom({}), null)
  assert.equal(recordingBranchFrom(null), null)
  assert.equal(MAIN_BRANCH_ID, '00000000-0000-0000-0000-000000000000')
})

test('no reader of the history is pinned to main', () => {
  const pinned = sources(src).filter((p) => /useChapters\(\s*['"]main['"]\s*\)/.test(readFileSync(p, 'utf8')))
  assert.deepEqual(pinned, [], 'every useChapters reader follows the active branch')
  for (const f of ['components/panels/ChapterList.tsx', 'components/panels/FeatureEditPanel.tsx', 'hooks/use-feature-locations.ts', 'hooks/use-chapters.ts']) {
    assert.doesNotMatch(read(f), /branch\s*=\s*['"]main['"]/, `${f} defaults to the active branch, not main`)
    assert.match(read(f), /useBranchStore\(/, `${f} reads the branch store`)
  }
})

test('the strip uses the shared store and the server seeds it', () => {
  const timeline = read('components/panels/Timeline.tsx')
  assert.doesNotMatch(timeline, /useState<string>\(MAIN_BRANCH_ID\)/, 'no strip-local branch')
  assert.match(timeline, /useBranchStore\(\(s\) => s\.activeBranchId\)/)
  assert.match(timeline, /syncFromServer/)
  const bridge = read('lib/ws-bridge.ts')
  const sync = bridge.slice(bridge.indexOf("case 'SceneSync'"), bridge.indexOf('break', bridge.indexOf("case 'SceneSync'")))
  assert.match(sync, /useBranchStore\.getState\(\)\.syncFromServer\(\)/, 'a rebuild re-reads the branch')
})
