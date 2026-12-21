// Run: node --experimental-strip-types --test test/concept-run.test.mjs
//
// "Build this one" is deterministic (Varun 2026-11-28: "this is deterministic
// software"): the same concept recipe always becomes the same kernel program,
// run by code against the kernel's REST routes -- never a chat message a
// language model re-reads and rebuilds by hand.
//
//  - ONE translation: the app runs `recipeToProgram` from roshera-mcp's own
//    source (src/concept_program.ts), the function the `concepts` playbook's
//    worked example is generated from -- not a copy.
//  - A recipe the kernel cannot build faithfully (a blend) is refused by that
//    function BEFORE any kernel call.
//  - The card's action runs the program through an injected transport and
//    posts the kernel's certificate for the built part; it never sends a turn.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const mcpSrc = join(here, '..', '..', 'roshera-mcp', 'src')

const { recipeToProgram } = await import('../../roshera-mcp/src/concept_program.ts')
const { runConceptBuild, makeConceptBuildAction, CONCEPT_BUILD_TOOLS } = await import('../src/lib/concept-run.ts')
const { conceptSetSchema } = await import('../src/lib/concept-recipe.ts')

/** The playbook's own concept set, read out of kb_concepts.ts between its markers. */
function playbookSet() {
  const src = readFileSync(join(mcpSrc, 'tools', 'kb_concepts.ts'), 'utf8')
  const m = /\/\* concept-example:begin \*\/([\s\S]*?)\/\* concept-example:end \*\//.exec(src)
  assert.ok(m, 'kb_concepts.ts carries the concept-example markers')
  return JSON.parse(m[1])
}
const RAW = playbookSet()
const PARSED = conceptSetSchema.parse(RAW)
const byId = (set, id) => set.concepts.find((c) => c.id === id)

// ─── a deterministic stand-in for the kernel's REST routes ──────────────────

/**
 * Answers the routes the concept build calls the way the api-server does
 * (solid_id + object.id on every mutating answer, the embedded certificate
 * under `perception`). Every call is logged. `failOn(method, path)` returns
 * an answer to send instead (a refusal), or undefined.
 */
function fakeKernel({ failOn } = {}) {
  const log = []
  const solids = new Map() // solid_id -> uuid
  let next = 1
  let csk = 0
  const uuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`
  const sound = { sound: true, verdict: 'SOUND -- full kernel certificate clean' }
  const json = (status, body) => ({ status, text: JSON.stringify(body) })
  const mint = (keepUuid) => {
    const id = next++
    const u = keepUuid ?? uuid(id)
    solids.set(id, u)
    return { object: { id: u }, solid_id: id, perception: sound }
  }
  const transport = async (method, path, body) => {
    log.push({ method, path, body: body === undefined ? undefined : JSON.parse(JSON.stringify(body)) })
    const refusal = failOn?.(method, path, body)
    if (refusal) return refusal
    if (method === 'POST' && /^\/api\/geometry\/(box|cylinder|cone)$/.test(path)) return json(200, mint())
    if (method === 'POST' && /^\/api\/agent\/parts\/\d+\/select-edge$/.test(path)) return json(200, { resolved: true, edge_id: 100 + log.length })
    if (method === 'GET' && path === '/api/scene/snapshot')
      return json(200, { objects: [...solids].map(([id, u]) => ({ id: u, analytical_geometry: { solid_id: id } })) })
    if (method === 'POST' && path === '/api/geometry/fillet') {
      const id = [...solids].find(([, u]) => u === body.object)?.[0]
      return json(200, { object: { id: body.object }, solid_id: id, perception: sound })
    }
    if (method === 'POST' && path === '/api/geometry/boolean') {
      for (const [id, u] of [...solids]) if (u === body.object_a || u === body.object_b) solids.delete(id)
      return json(200, mint(body.object_a))
    }
    if (method === 'POST' && path === '/api/csketch') return json(200, { id: `cs-${++csk}` })
    if (method === 'POST' && /^\/api\/csketch\/[^/]+\/polyline$/.test(path)) return json(200, { id: `ent-${log.length}` })
    if (method === 'POST' && /^\/api\/csketch\/[^/]+\/extrude$/.test(path)) return json(200, mint())
    if (method === 'POST' && /^\/api\/parts\/uuid\/[^/]+\/name$/.test(path)) return json(200, { name: body.name })
    if (method === 'GET' && /^\/api\/agent\/parts\/\d+\/perception\?full=1$/.test(path))
      return json(200, { verdict: 'SOUND -- full kernel certificate clean', cert: { sound: true, watertight: true } })
    return json(404, { error: `fake kernel: no route ${method} ${path}` })
  }
  return { transport, log }
}

/** The kernel-building calls only (naming and the certificate read come after). */
const programCalls = (log) => log.filter((c) => !/\/name$|\/perception\?full=1$/.test(c.path))

// ─── one translation, deterministic ─────────────────────────────────────────

test('same recipe -> byte-identical program, twice, raw or as the card parsed it', () => {
  for (const id of ['A', 'B']) {
    const raw = JSON.stringify(recipeToProgram(byId(RAW, id).recipe))
    assert.equal(JSON.stringify(recipeToProgram(byId(RAW, id).recipe)), raw, `concept ${id}: twice from the raw JSON`)
    // The card hands over the zod-parsed concept, with u_axis / v_axis / axis
    // defaults filled in: the program must not change because of that.
    assert.equal(JSON.stringify(recipeToProgram(byId(PARSED, id).recipe)), raw, `concept ${id}: parsed == raw`)
    assert.equal(JSON.stringify(recipeToProgram(byId(PARSED, id).recipe)), raw, `concept ${id}: parsed, twice`)
  }
})

test('the app runs the translation from roshera-mcp, not a copy of it', () => {
  const run = readFileSync(join(here, '..', 'src', 'lib', 'concept-run.ts'), 'utf8')
  assert.match(run, /from '\.\.\/\.\.\/\.\.\/roshera-mcp\/src\/concept_program\.ts'/)
  assert.doesNotMatch(run, /function\s+recipeToProgram|function\s+shapeOps/, 'no second translation in the app')
  // And the playbook builds its worked example from the same module.
  const kb = readFileSync(join(mcpSrc, 'tools', 'kb_concepts.ts'), 'utf8')
  assert.match(kb, /from "\.\.\/concept_program\.js"/)
  assert.doesNotMatch(kb, /function\s+recipeToProgram|function\s+shapeOps/, 'no second translation in kb_concepts.ts')
})

test('the executor knows every verb the translation can emit', () => {
  const emitted = new Set()
  for (const c of RAW.concepts) {
    const p = recipeToProgram(c.recipe)
    if ('ops' in p) for (const op of p.ops) emitted.add(op.tool)
  }
  // Every shape kind the schema allows, so a kind the playbook example does not use is covered too.
  const every = recipeToProgram({
    steps: [
      { op: 'union', shape: { kind: 'plate', center: [0, 0, 0], width: 40, depth: 40, height: 5, corner_radius: 4 } },
      { op: 'union', shape: { kind: 'cone', center: [0, 0, 5], base_radius: 6, top_radius: 3, height: 8 } },
      { op: 'union', shape: { kind: 'rib', origin: [0, 0, 5], leg_a: [10, 0, 0], leg_b: [0, 0, 10], thickness: 2 } },
      { op: 'subtract', shape: { kind: 'slot', center: [0, 10, -1], dir: [1, 0, 0], normal: [0, 0, 1], length: 20, width: 5, depth: 7 } },
      { op: 'intersect', shape: { kind: 'box', center: [0, 0, -1], width: 50, depth: 50, height: 30 } },
      { op: 'subtract', shape: { kind: 'cylinder', center: [0, 0, -1], radius: 2, height: 30 } },
    ],
  })
  assert.ok('ops' in every)
  for (const op of every.ops) emitted.add(op.tool)
  for (const tool of emitted) assert.ok(CONCEPT_BUILD_TOOLS.includes(tool), `the executor runs '${tool}'`)
})

// ─── refused before any kernel call ─────────────────────────────────────────

test('a blended recipe is refused by the translation before any network call', async () => {
  const c = byId(PARSED, 'C')
  const expected = recipeToProgram(c.recipe)
  assert.equal(expected.refused, true, 'concept C carries a blend')
  let calls = 0
  const transport = async () => {
    calls += 1
    throw new Error('the transport must not be reached')
  }
  const out = await runConceptBuild(c, transport)
  assert.equal(out.kind, 'refused')
  assert.equal(out.reason, expected.reason, 'the reason is the translation\'s own, verbatim')
  assert.equal(calls, 0, 'no kernel call for a refused recipe')
})

// ─── built: exactly the program, deterministically ──────────────────────────

test('concept B runs exactly its program against the kernel routes, and the same calls twice', async () => {
  const c = byId(PARSED, 'B')
  const program = recipeToProgram(c.recipe)
  const first = fakeKernel()
  const progress = []
  const out1 = await runConceptBuild(c, first.transport, (p) => progress.push(p))
  assert.equal(out1.kind, 'built', JSON.stringify(out1))
  assert.equal(out1.ops, program.ops.length)
  assert.equal(typeof out1.part_id, 'number')
  assert.match(out1.name, /Flat plate, motor face-mounted/)
  assert.equal(out1.perception?.cert?.sound, true, 'the certificate is the kernel\'s full-certificate read')
  // Progress names every op in order, then the certificate read.
  assert.deepEqual(progress.slice(0, program.ops.length).map((p) => p.tool), program.ops.map((o) => o.tool))

  // The box op sent the recipe's own numbers, the MCP create_box body.
  const box = first.log[0]
  assert.deepEqual(box, {
    method: 'POST',
    path: '/api/geometry/box',
    body: { center: [0, 0, 0], u_axis: [1, 0, 0], v_axis: [0, 1, 0], width: 60, depth: 60, height: 6, name: null },
  })
  // The plate's four corner edges were named, then filleted at its corner radius.
  const fillet = first.log.find((c) => c.path === '/api/geometry/fillet')
  assert.equal(fillet.body.radius, 6)
  assert.equal(fillet.body.edges.length, 4)
  assert.equal(fillet.body.all_edges, false)
  // The last call reads the kernel's full certificate for the built part.
  assert.equal(first.log.at(-1).path, `/api/agent/parts/${out1.part_id}/perception?full=1`)

  const second = fakeKernel()
  const out2 = await runConceptBuild(c, second.transport)
  assert.deepEqual(second.log, first.log, 'the same recipe sends byte-identical kernel calls')
  assert.deepEqual(out2, out1)
})

test('concept A (sketched ribs, bores) runs end to end against the routes', async () => {
  const k = fakeKernel()
  const out = await runConceptBuild(byId(PARSED, 'A'), k.transport)
  assert.equal(out.kind, 'built', JSON.stringify(out))
  const extrude = k.log.find((c) => /\/extrude$/.test(c.path))
  assert.equal(extrude.body.distance, 5)
  assert.deepEqual(extrude.body.plane, { origin: [22.5, -15, 5], u_axis: [0, 1, 0], v_axis: [0, 0, 1] })
  assert.equal(programCalls(k.log).filter((c) => c.path === '/api/geometry/boolean').length, 10)
})

// ─── failed: the kernel's typed error, verbatim, and nothing after it ───────

test('a kernel refusal stops the program there with the kernel\'s own error', async () => {
  const refusal = { error: 'boolean refused: operands do not intersect', error_code: 'boolean_failed', retryable: false }
  const k = fakeKernel({
    failOn: (method, path) => (path === '/api/geometry/boolean' ? { status: 422, text: JSON.stringify(refusal) } : undefined),
  })
  const c = byId(PARSED, 'B')
  const program = recipeToProgram(c.recipe)
  const at = program.ops.findIndex((o) => o.tool === 'boolean')
  const out = await runConceptBuild(c, k.transport)
  assert.equal(out.kind, 'failed')
  assert.equal(out.at, at)
  assert.equal(out.tool, 'boolean')
  assert.equal(out.completed, at)
  assert.ok(out.error.includes(JSON.stringify(refusal)), `verbatim kernel body in: ${out.error}`)
  assert.ok(out.error.includes('422'))
  assert.equal(k.log.filter((c) => c.path === '/api/geometry/boolean').length, 1, 'nothing runs after the refusal')
  assert.ok(!k.log.some((c) => /\/name$/.test(c.path)), 'a failed build names nothing')
})

test('an op that comes back unsound halts the build: the next op would build on a defect', async () => {
  const k = fakeKernel({
    failOn: (method, path) =>
      path === '/api/geometry/fillet'
        ? { status: 200, text: JSON.stringify({ object: { id: 'x' }, solid_id: 1, perception: { sound: false, verdict: 'UNSOUND -- 2 open edges' } }) }
        : undefined,
  })
  const out = await runConceptBuild(byId(PARSED, 'B'), k.transport)
  assert.equal(out.kind, 'failed')
  assert.equal(out.tool, 'fillet_edges')
  assert.match(out.error, /UNSOUND -- 2 open edges/)
})

// ─── the card's action: runs the program, posts the certificate, sends no turn ──

test('the Build action runs the translation through the injected transport and posts the kernel certificate', async () => {
  const k = fakeKernel()
  const posted = []
  let refreshed = 0
  const build = makeConceptBuildAction({
    transport: k.transport,
    post: (text) => posted.push(text),
    refreshScene: async () => {
      refreshed += 1
    },
  })
  const set = { id: PARSED.id, title: PARSED.title }
  const out = await build(byId(PARSED, 'B'), set)
  assert.equal(out.kind, 'built')
  assert.equal(refreshed, 1, 'the viewport re-reads the scene once the part exists')
  assert.equal(posted.length, 1)
  assert.match(posted[0], /```roshera:soundness\n/)
  const fence = JSON.parse(/```roshera:soundness\n([\s\S]*?)\n```/.exec(posted[0])[1])
  assert.equal(fence.part_id, out.part_id)
  assert.equal(fence.sound, true)

  // A refused recipe posts its refusal and touches neither the kernel nor the scene.
  const before = k.log.length
  const refused = await build(byId(PARSED, 'C'), set)
  assert.equal(refused.kind, 'refused')
  assert.equal(k.log.length, before)
  assert.equal(refreshed, 1)
  assert.equal(posted.length, 2)
  assert.ok(posted[1].includes(refused.reason))
  assert.doesNotMatch(posted[1], /roshera:soundness/, 'a refusal carries no certificate')
})

test('after a reload the board alone says the concept is built: the button stays disabled, Build again is offered', async () => {
  const { findConceptBuild, conceptBuildControl, conceptSetKey, recipeFingerprint } = await import('../src/lib/concept-build.ts')
  const k = fakeKernel()
  const board = []
  const build = makeConceptBuildAction({
    transport: k.transport,
    post: (text) => board.push({ author: 'system', text }),
    refreshScene: async () => {},
  })
  const b = byId(PARSED, 'B')
  const key = conceptSetKey(PARSED, 'bb-line')
  const out = await build(b, { id: PARSED.id, title: PARSED.title, key })
  assert.equal(out.kind, 'built')
  // "Reload": nothing survives but the board's persisted lines.
  const reloaded = JSON.parse(JSON.stringify(board))
  const found = findConceptBuild(reloaded, key, b.id, recipeFingerprint(b.recipe))
  assert.ok(found, 'the record outlives the card')
  assert.equal(found.record.part_id, out.part_id)
  const control = conceptBuildControl({ kind: 'done', ...found }, true)
  assert.equal(control.primary.enabled, false, 'no silent second build')
  assert.equal(control.again, true)
  assert.match(control.status, new RegExp(`part ${out.part_id}\\)`))
})

test('the board wires Build to the deterministic action, never to a chat turn', () => {
  // Round B3 moved a line's card actions into one hook (cards/use-line-actions.ts),
  // shared by the line and by a plan slot drawing that line's row.
  const line = readFileSync(join(here, '..', 'src', 'components', 'panels', 'BlackboardLine.tsx'), 'utf8')
  assert.match(line, /useLineCardActions\(line, onCommit\)/, 'BlackboardLine takes its card actions from the shared hook')
  const actions = readFileSync(join(here, '..', 'src', 'components', 'panels', 'cards', 'use-line-actions.ts'), 'utf8')
  assert.match(actions, /makeConceptBuildAction\(/, 'the line actions build through makeConceptBuildAction')
  assert.doesNotMatch(line + actions, /requestBuild/, 'the old send-a-turn action is gone')
  const card = readFileSync(join(here, '..', 'src', 'components', 'panels', 'cards', 'ConceptCard.tsx'), 'utf8')
  assert.match(card, /actions\s*\.buildConcept\(/)
  assert.doesNotMatch(card, /buildRequestText|sendPrompt/)
})
