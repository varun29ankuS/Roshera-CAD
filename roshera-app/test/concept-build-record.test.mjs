// Run: node --experimental-strip-types --test test/concept-build-record.test.mjs
//
// "Build this one" runs once (Varun 2026-11-28: "fix the gaps"). The build's
// outcome used to live only in the card's React state, so after a reload the
// button was enabled again and a second click built an identical second part.
// The outcome is now a RECORD on the board: the system line the build posts
// carries it (a markdown link definition, which renders nothing), keyed by
// the concept set, the concept id and a fingerprint of the recipe. The card
// reads it from the board on every render -- before and after a reload alike
// -- and shows the outcome with the button disabled. Building again is an
// explicit, labelled action ("Build again"), never a silent duplicate. A
// changed recipe ("B but stiffer") is a different concept: not yet built.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const B = await import('../src/lib/concept-build.ts')
const { parseCard } = await import('../src/lib/blackboard-cards.ts')
const { BRACKET_SET, clone } = await import('./concept-fixtures.mjs')

const SET = parseCard('concept', JSON.stringify(BRACKET_SET)).card.card
const A = SET.concepts[0]
const Bc = SET.concepts[1]
const KEY = B.conceptSetKey(SET)
const LABEL = { id: SET.id, title: SET.title, key: KEY }

const BUILT = {
  kind: 'built',
  part_id: 12,
  object_uuid: 'u-12',
  name: B.conceptPartName(Bc),
  perception: { verdict: 'SOUND', cert: { sound: true } },
  ops: 13,
}
const REFUSED = { kind: 'refused', reason: 'step 1 carries a blend: the kernel has no faithful fillet here' }
const FAILED = { kind: 'failed', at: 7, tool: 'boolean', error: 'POST /api/geometry/boolean → 422: {"error":"no"}', completed: 7, total: 13 }

const sys = (text) => ({ author: 'system', text })
const fp = (c) => B.recipeFingerprint(c.recipe)

// ─── the fingerprint ────────────────────────────────────────────────────────

test('the recipe fingerprint is deterministic, ignores key order, and changes with any number', () => {
  assert.match(fp(A), /^[0-9a-f]{8}$/)
  assert.equal(fp(A), B.recipeFingerprint(clone(A.recipe)))
  // Same recipe, keys in another order: same fingerprint.
  const flipKeys = (v) =>
    Array.isArray(v) ? v.map(flipKeys) : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v).reverse().map(([k, x]) => [k, flipKeys(x)])) : v
  const reordered = flipKeys(clone(A.recipe))
  assert.notEqual(JSON.stringify(reordered), JSON.stringify(A.recipe), 'control: the keys really are in another order')
  assert.equal(B.recipeFingerprint(reordered), fp(A))
  // "B but stiffer": one number changed is a different recipe.
  const stiffer = clone(A.recipe)
  stiffer.steps[0].shape.center = stiffer.steps[0].shape.center.map((x, i) => (i === 0 ? x + 0.5 : x))
  assert.notEqual(B.recipeFingerprint(stiffer), fp(A))
  assert.notEqual(fp(A), fp(Bc))
})

test('the set key: the set id when there is one, else the owning line, else the title', () => {
  assert.equal(B.conceptSetKey({ id: 'motor-bracket', title: 't' }, 'bb-1'), 'set:motor-bracket')
  assert.equal(B.conceptSetKey({ title: 't' }, 'bb-1'), 'line:bb-1')
  assert.equal(B.conceptSetKey({ title: 't' }), 'title:t')
  assert.equal(B.conceptSetKey({}), 'untitled')
})

// ─── the record the build posts, and finding it again ──────────────────────

test('a built outcome posts a record the card finds again from the board alone', () => {
  const line = B.conceptBoardLine(LABEL, Bc, BUILT)
  // The record renders nothing: a markdown link reference definition on its own last line.
  assert.match(line, /\n\n\[roshera:concept-build\]: #\S+$/)
  const found = B.findConceptBuild([sys(line)], KEY, Bc.id, fp(Bc))
  assert.ok(found, 'the record is found')
  assert.equal(found.record.kind, 'built')
  assert.equal(found.record.part_id, 12)
  assert.equal(found.record.name, BUILT.name)
  assert.equal(found.record.status, B.conceptBuildStatusText(BUILT), 'the card says exactly what it said when the build finished')
  assert.equal(found.builds, 1)
})

test('refused and failed outcomes are recorded too, with their reason', () => {
  const r = B.findConceptBuild([sys(B.conceptBoardLine(LABEL, Bc, REFUSED))], KEY, Bc.id, fp(Bc))
  assert.equal(r.record.kind, 'refused')
  assert.ok(r.record.status.includes(REFUSED.reason))
  assert.equal(r.builds, 0)
  const f = B.findConceptBuild([sys(B.conceptBoardLine(LABEL, Bc, FAILED))], KEY, Bc.id, fp(Bc))
  assert.equal(f.record.kind, 'failed')
  assert.match(f.record.status, /op 8 of 13 \(boolean\)/)
})

test('a record belongs to one concept of one set with one recipe -- nothing else matches it', () => {
  const lines = [sys(B.conceptBoardLine(LABEL, Bc, BUILT))]
  assert.equal(B.findConceptBuild(lines, KEY, A.id, fp(A)), null, 'another concept of the same set')
  assert.equal(B.findConceptBuild(lines, 'set:another-set', Bc.id, fp(Bc)), null, 'the same concept id in another set')
  const stiffer = clone(Bc.recipe)
  stiffer.steps[0].shape.center[0] += 1
  assert.equal(B.findConceptBuild(lines, KEY, Bc.id, B.recipeFingerprint(stiffer)), null, 'a changed recipe is not yet built')
  // Control: the matching query still finds it (the detector is not dead).
  assert.ok(B.findConceptBuild(lines, KEY, Bc.id, fp(Bc)))
})

test('only the system writes a record: an agent or user line quoting one does not count', () => {
  const text = B.conceptBoardLine(LABEL, Bc, BUILT)
  assert.equal(B.findConceptBuild([{ author: 'agent', text }], KEY, Bc.id, fp(Bc)), null)
  assert.equal(B.findConceptBuild([{ author: 'user', text }], KEY, Bc.id, fp(Bc)), null)
})

test('a malformed record is ignored, never half-read', () => {
  const good = B.conceptBoardLine(LABEL, Bc, BUILT)
  const broken = good.replace(/#(\S+)$/, '#%7B%22v%22%3A1%7D')
  assert.equal(B.findConceptBuild([sys(broken)], KEY, Bc.id, fp(Bc)), null)
  assert.equal(B.findConceptBuild([sys(good.replace(/#(\S+)$/, '#%E0%A4%A'))], KEY, Bc.id, fp(Bc)), null, 'bad URI encoding')
})

test('the latest record wins, and every built part is counted', () => {
  const second = { ...BUILT, part_id: 19, object_uuid: 'u-19' }
  const lines = [
    sys(B.conceptBoardLine(LABEL, Bc, BUILT)),
    sys('Scene sync ok'),
    sys(B.conceptBoardLine(LABEL, Bc, FAILED)),
    sys(B.conceptBoardLine(LABEL, Bc, second)),
  ]
  const found = B.findConceptBuild(lines, KEY, Bc.id, fp(Bc))
  assert.equal(found.record.kind, 'built')
  assert.equal(found.record.part_id, 19)
  assert.equal(found.builds, 2)
})

// ─── what the card shows ────────────────────────────────────────────────────

test('the card: Build this one until there is an outcome; then the outcome, disabled, and an explicit Build again', () => {
  const idle = B.conceptBuildControl({ kind: 'idle' }, true)
  assert.deepEqual(idle.primary, { label: 'Build this one', enabled: true })
  assert.equal(idle.again, false)
  assert.equal(idle.status, null)

  const building = B.conceptBuildControl({ kind: 'building', progress: null }, true)
  assert.equal(building.primary.enabled, false)
  assert.equal(building.again, false)

  const built = B.findConceptBuild([sys(B.conceptBoardLine(LABEL, Bc, BUILT))], KEY, Bc.id, fp(Bc))
  const done = B.conceptBuildControl({ kind: 'done', ...built }, true)
  assert.deepEqual(done.primary, { label: 'built', enabled: false }, 'a built concept cannot be built again by the same button')
  assert.equal(done.again, true, 'building again is its own, labelled action')
  assert.equal(B.CONCEPT_BUILD_AGAIN_LABEL, 'Build again')
  assert.match(done.status, new RegExp(`^built: ${BUILT.name.replace(/[()]/g, '\\$&')} \\(part 12\\)`))

  // A refusal is deterministic: building again would refuse again.
  const refused = B.findConceptBuild([sys(B.conceptBoardLine(LABEL, Bc, REFUSED))], KEY, Bc.id, fp(Bc))
  const r = B.conceptBuildControl({ kind: 'done', ...refused }, true)
  assert.deepEqual(r.primary, { label: 'refused', enabled: false })
  assert.equal(r.again, false)

  const failed = B.findConceptBuild([sys(B.conceptBoardLine(LABEL, Bc, FAILED))], KEY, Bc.id, fp(Bc))
  const f = B.conceptBuildControl({ kind: 'done', ...failed }, true)
  assert.deepEqual(f.primary, { label: 'failed', enabled: false })
  assert.equal(f.again, true)

  // Not on a live board (no kernel): nothing can be built, but a record still reads.
  assert.equal(B.conceptBuildControl({ kind: 'idle' }, false).primary.enabled, false)
  assert.equal(B.conceptBuildControl({ kind: 'done', ...built }, false).again, false)
  assert.ok(B.conceptBuildControl({ kind: 'done', ...built }, false).status)
})

test('two parts from one recipe are said on the card', () => {
  const second = { ...BUILT, part_id: 19 }
  const found = B.findConceptBuild(
    [sys(B.conceptBoardLine(LABEL, Bc, BUILT)), sys(B.conceptBoardLine(LABEL, Bc, second))],
    KEY,
    Bc.id,
    fp(Bc),
  )
  assert.match(B.conceptBuildControl({ kind: 'done', ...found }, true).status, /2 parts built from this recipe/)
})

test('the card reads its outcome from the board and offers Build again by name', () => {
  const card = readFileSync(join(here, '..', 'src', 'components', 'panels', 'cards', 'ConceptCard.tsx'), 'utf8')
  assert.match(card, /findConceptBuild\(/, 'the outcome comes from the board record')
  assert.match(card, /conceptBuildControl\(/, 'the button follows the tested control')
  assert.match(card, /CONCEPT_BUILD_AGAIN_LABEL/, 'building again is the labelled action')
  assert.doesNotMatch(card, /useState<BuildState>\(\{ kind: 'idle' \}\)[\s\S]*build\.kind !== 'idle'/, 'no per-card state decides the button any more')
})
