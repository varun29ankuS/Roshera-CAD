import { test } from 'node:test'
import assert from 'node:assert/strict'

const { parseCard, invariantState, isDfmReport, topologyLabel } = await import('../src/lib/blackboard-cards.ts')

// verify_part output, verbatim from a live Blackboard line (2026-11-15).
const soundness = {"part_id":12,"sound":true,"brep_valid":true,"brep_watertight":true,"manifold":true,"shells_outward":true,"misoriented_shells":[],"self_intersection_free":true,"tessellation_clean":true,"mesh_quality_clean":true,"construction_consistent":"not_applicable","eyes_consistent":"consistent","verdict":"SOUND — full kernel certificate clean (closed, manifold, self-intersection-free, mesh-quality-clean)","cert":{"sound":true,"brep_valid":true,"watertight":true,"manifold":true,"oriented":true,"self_intersection_free":true,"euler_characteristic":-8,"boundary_edges":0,"nonmanifold_edges":0,"inconsistent_directed_edges":0,"errors":[],"model_debris_orphan_faces":0}}

// dfm_check output (the kernel's DfmReport), verbatim from the same session.
const dfmReport = {"pack":"fdm","params":{"pack":"fdm","nozzle_diameter":0.4,"build_direction":[0,0,1]},"verdicts":[{"rule":"fdm.overhang","verdict":{"kind":"unverifiable","regions":[58,59,60,61,63,64,65],"reason":{"kind":"unsupported_surface","surface_type":"cylinder","analyzer":"face_orientation_field (...)"}},"provenance":{"kind":"shop_practice","note":"45° overhang; practice-derived, no governing standard"}},{"rule":"fdm.min_wall","verdict":{"kind":"unverifiable","regions":[56,57,62,63,64,65],"reason":{"kind":"unsupported_topology","detail":"candidate wall pair ..."}},"provenance":{"kind":"shop_practice","note":"wall thickness >= 2x nozzle diameter; ..."}},{"rule":"fdm.trapped_volume","verdict":{"kind":"pass","margin":{"value":0,"derivation":{"kind":"analytic","surface_type":"plane","method":"fdm.trapped_volume: no enclosed voids found"}}},"provenance":{"kind":"shop_practice","note":"..."}}],"summary":{"kind":"inconclusive","unverifiable":3}}

function parsed(kind, payload) {
  const r = parseCard(kind, JSON.stringify(payload))
  assert.equal(r.ok, true, r.ok ? '' : r.error)
  return r.card.card
}

test('the live verify_part payload validates as a soundness card', () => {
  const card = parsed('soundness', soundness)
  assert.equal(card.sound, true)
  assert.equal(card.construction_consistent, 'not_applicable')
  assert.equal(card.eyes_consistent, 'consistent')
})

test('the certificate id rides on the card: from verify_part\'s top level, or lifted from its cert (round R)', () => {
  const id = 'sha256:' + '0f'.repeat(32)
  assert.equal(parsed('soundness', { ...soundness, certificate_id: id }).certificate_id, id)
  assert.equal(parsed('soundness', { ...soundness, cert: { ...soundness.cert, certificate_id: id } }).certificate_id, id)
  assert.equal(parsed('soundness', soundness).certificate_id ?? null, null, 'none sent: none shown')
})

test('brep_watertight and the nested cert fill the fields the card shows', () => {
  const card = parsed('soundness', soundness)
  assert.equal(card.watertight, true)
  assert.equal(card.euler_characteristic, -8)
  assert.equal(card.open_edges, 0)
  assert.equal(card.nonmanifold_edges, 0)
})

test('tri-state consistency: only inconsistent fails, not_applicable is neither pass nor fail', () => {
  assert.equal(invariantState('consistent'), 'pass')
  assert.equal(invariantState('inconsistent'), 'fail')
  assert.equal(invariantState('not_applicable'), 'na')
  assert.equal(invariantState(true), 'pass')
  assert.equal(invariantState(false), 'fail')
  assert.equal(invariantState(null), 'not_run')
  assert.equal(invariantState(undefined), 'not_run')
})

test('legacy boolean consistency still validates', () => {
  const card = parsed('soundness', { ...soundness, construction_consistent: true, eyes_consistent: null })
  assert.equal(invariantState(card.construction_consistent), 'pass')
  assert.equal(invariantState(card.eyes_consistent), 'not_run')
})

test('an unknown consistency word is refused, not guessed', () => {
  const r = parseCard('soundness', JSON.stringify({ ...soundness, eyes_consistent: 'probably' }))
  assert.equal(r.ok, false)
})

test('the topology certificate is read from the nested cert, with its Betti numbers', () => {
  const topology = {
    consistent: 'consistent',
    brep: { b0: 1, b1: 4, b2: 0 },
    mesh: { b0: 1, b1: 4, b2: 0 },
    notes: [],
  }
  const card = parsed('soundness', {
    ...soundness,
    cert: { ...soundness.cert, topology_consistent: 'consistent', topology },
  })
  assert.equal(invariantState(card.topology_consistent), 'pass')
  assert.equal(topologyLabel(card), '1 · 4 · 0')
})

test('disagreeing Betti numbers show both counts, B-Rep first, and fail', () => {
  const card = parsed('soundness', {
    ...soundness,
    topology_consistent: 'inconsistent',
    topology: { brep: { b0: 1, b1: 4, b2: 0 }, mesh: { b0: 1, b1: 3, b2: 0 } },
  })
  assert.equal(invariantState(card.topology_consistent), 'fail')
  assert.equal(topologyLabel(card), '1 · 4 · 0 ≠ 1 · 3 · 0')
})

test('a payload without the topology field still renders, as not run', () => {
  const card = parsed('soundness', soundness)
  assert.equal(invariantState(card.topology_consistent), 'not_run')
  assert.equal(topologyLabel(card), undefined)
  const notRun = parsed('soundness', { ...soundness, topology_consistent: 'not_run' })
  assert.equal(invariantState(notRun.topology_consistent), 'not_run')
})

test('the live DfmReport validates as a dfm card', () => {
  const card = parsed('dfm', dfmReport)
  assert.equal(isDfmReport(card), true)
  assert.equal(card.verdicts.length, 3)
  assert.deepEqual(card.summary, { kind: 'inconclusive', unverifiable: 3 })
})

test('unverifiable rules in the report keep their kind, regions and reason', () => {
  const card = parsed('dfm', dfmReport)
  const overhang = card.verdicts[0]
  assert.equal(overhang.verdict.kind, 'unverifiable')
  assert.deepEqual(overhang.verdict.regions, [58, 59, 60, 61, 63, 64, 65])
  assert.equal(overhang.verdict.reason.kind, 'unsupported_surface')
  assert.equal(overhang.provenance.note, '45° overhang; practice-derived, no governing standard')
})

test('the rows under a rule reach the card, and an unknown shape of them is refused', () => {
  const rule = {
    ...dfmReport.verdicts[1],
    features: [{ faces: [4], value: 0.6, limit: 0.8, verdict: 'violation', method: 'gap', bound: { lo: 0.5, hi: 0.6 } }],
    refused: [{ faces: [56, 57], reason: { kind: 'unsupported_topology', detail: 'd' } }],
  }
  assert.deepEqual(parsed('dfm', rule).features, rule.features)
  assert.deepEqual(parsed('dfm', { ...dfmReport, verdicts: [rule] }).verdicts[0].refused, rule.refused)
  const none = { rule: 'fdm.min_bore', verdict: { kind: 'not_applicable', reason: 'no hole on this part' }, provenance: rule.provenance }
  assert.equal(parsed('dfm', none).verdict.kind, 'not_applicable')
  assert.equal(parseCard('dfm', JSON.stringify({ ...rule, features: [{ faces: [4] }] })).ok, false)
})

test('a single RuleVerdict still validates as a dfm card', () => {
  const card = parsed('dfm', dfmReport.verdicts[2])
  assert.equal(isDfmReport(card), false)
  assert.equal(card.rule, 'fdm.trapped_volume')
})

test('a report whose summary is missing is refused', () => {
  const { summary: _s, ...rest } = dfmReport
  const r = parseCard('dfm', JSON.stringify(rest))
  assert.equal(r.ok, false)
})

// The certificate's station graph, as drawing_dimensions answers it (one line
// per axis, then faces no axis can check), carried onto the sheet card.
test('a sheet card carries the station-graph lines, each with its own verdict', async () => {
  const { stationLineStatus } = await import('../src/lib/blackboard-cards.ts')
  const stations = [
    'X · 3 of 3 located ✓',
    'Y · 2 of 3 located ✗ · y = 10 (face 7) located by nothing',
    'Z · 2 of 2 located ✓',
    '1 face square to no axis, not checked here',
  ]
  const card = parsed('sheet', { name: 'L block', sound: true, complete: true, stations })
  assert.deepEqual(card.stations, stations)
  assert.deepEqual(stations.map(stationLineStatus), [true, false, true, null])
})

// Rehearsing the product video 2026-12-16: Opus wrote its part summary with
// "material": "steel" and a plain-text "provenance", and the Blackboard showed
// a red "payload failed validation" box with raw JSON instead of the card. A
// material given by name is its name; a provenance in words says nothing per
// quantity, so it reads as unstated -- never guessed.
test('a part card takes a material by name and drops a provenance given in words', async () => {
  const { partCardSchema } = await import('../src/lib/blackboard-cards.ts')
  const r = partCardSchema.safeParse({ part: 'Plain flange', part_id: 8, mass: 0.53, material: 'steel', provenance: 'kernel mass properties', sound: true })
  assert.ok(r.success, JSON.stringify(r.error?.issues))
  assert.deepEqual(r.data.material, { name: 'steel' })
  assert.equal(r.data.provenance, undefined)
  // The structured forms still pass as they were.
  const s = partCardSchema.safeParse({ part: 'x', mass: 1, material: { name: 'Al 6061', density: 2.7 }, provenance: { volume: { exactness: 'exact' } } })
  assert.ok(s.success)
  assert.equal(s.data.material.density, 2.7)
})
