// Run: node --experimental-strip-types --test test/blackboard-echo.test.mjs
//
// The Blackboard echoed a person's own actions in render statistics: "box (24
// verts, 12 tris, 0 ms)", "Created **Extrude 1** -- 4 x 4 x 10 mm . 792 tris",
// and the collapsed strip read "box (24 verts, 12 tris, 0 ms). . Box . Extrude".
// An engineer reads sizes, not triangle counts. Echoes now carry the name and
// size only; lines already saved in a notebook still group and name cleanly.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { buildStepOpName, isBuildStepLine } from '../src/lib/blackboard-groups.ts'

const line = (text, author = 'system') => ({ id: text, text, author, timestamp: 0 })

test('a build echo is a build step, in its new words and in the old saved ones', () => {
  assert.ok(isBuildStepLine(line('Created **Extrude 1** — 4 × 4 × 10 mm')))
  assert.ok(isBuildStepLine(line('Created **Extrude 1** — 4 × 4 × 10 mm · volume 160 mm³')))
  assert.ok(isBuildStepLine(line('Created box.')))
  assert.ok(isBuildStepLine(line('Created **bore 1/4** — 18 × 18 × 20 mm · 792 tris')), 'saved before')
  assert.ok(isBuildStepLine(line('Created cube (8 verts, 12 tris, 3 ms).')), 'saved before')
  assert.ok(!isBuildStepLine(line('Created box.', 'user')), "a person's own words are never folded")
})

test('a step is named by what it made, never by render statistics', () => {
  assert.equal(buildStepOpName(line('Created box.')), 'box')
  assert.equal(buildStepOpName(line('Created box (24 verts, 12 tris, 0 ms).')), 'box', 'a saved line names cleanly too')
  assert.equal(buildStepOpName(line('Created **Extrude 1** — 4 × 4 × 10 mm')), 'Extrude 1')
})

test('the echoes are written without triangle or vertex counts', () => {
  const read = (p) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8')
  assert.doesNotMatch(read('lib/ws-bridge.ts'), /parts\.push\(`\$\{triCount\} tris`\)/)
  assert.doesNotMatch(read('lib/model-actions.ts'), /verts, \$\{/)
})

// The strip closing a turn read "Kernel evidence ... no certificate shown" --
// engine words. It reads "Check", and a turn that built a part with no
// soundness check still says so, in plain words: "not checked".
test('the turn check reads in plain words and still says when nothing was checked', async () => {
  const strip = readFileSync(new URL('../src/components/panels/TurnEvidenceStrip.tsx', import.meta.url), 'utf8')
  assert.doesNotMatch(strip, />\s*Kernel evidence\s*</)
  assert.match(strip, /aria-label=\{`Check for this turn/)
  const ev = readFileSync(new URL('../src/lib/turn-evidence.ts', import.meta.url), 'utf8')
  assert.match(ev, /source: 'uncertified', verdict: 'inconclusive', word: 'not checked'/)
})

// Seen live 2026-12-15: one cylinder's echoes read "Cylinder · cylinder ·
// Cylinder -- 3 steps". The same step named in two cases is one step name.
test('the same step named in different case folds into one, the first spelling kept', async () => {
  const { groupBuildStepsByName, buildStepBreadcrumb } = await import('../src/lib/blackboard-groups.ts')
  const segs = groupBuildStepsByName([line('Created **Cylinder**'), line('Created cylinder.'), line('Created **Cylinder** — 10 × 10 × 10 mm')])
  assert.deepEqual(segs.map((s) => [s.name, s.count]), [['Cylinder', 3]])
  assert.equal(buildStepBreadcrumb(segs).full, 'Cylinder ×3')
})
