import { test } from 'node:test'
import assert from 'node:assert/strict'

const { dfmRows, dfmFaceTints, dfmFocusTints, dfmSummary } = await import('../src/lib/dfm.ts')

// Trimmed from the real FDM report on the hub flange (solid 12), 2026-11-13.
const fdm = {
  pack: 'fdm',
  params: { pack: 'fdm', nozzle_diameter: 0.4, build_direction: [0, 0, 1] },
  verdicts: [
    { rule: 'fdm.trapped_volume', verdict: { kind: 'pass', margin: { value: 0, derivation: { kind: 'analytic' } } }, provenance: { kind: 'shop_practice', note: 'no enclosed voids' } },
    { rule: 'fdm.min_wall', verdict: { kind: 'unverifiable', regions: [56, 57, 62], reason: { kind: 'unsupported_topology', detail: 'candidate wall pair (faces 56, 57): loop shape does not admit an exact overlap in v1' } }, provenance: { kind: 'shop_practice', note: 'wall thickness >= 2x nozzle diameter' } },
    { rule: 'fdm.overhang', verdict: { kind: 'violation', witnesses: [56], measured: { value: 90, derivation: { kind: 'analytic' } }, limit: { value: 45, derivation: { kind: 'analytic' } } }, provenance: { kind: 'shop_practice', note: '45° overhang; practice-derived, no governing standard' } },
  ],
  summary: { kind: 'violations', count: 1 },
}

test('findings to fix come first, then the ones that could not be checked, then passes', () => {
  assert.deepEqual(dfmRows(fdm).map((r) => [r.rule, r.state]), [
    ['fdm.overhang', 'fix'],
    ['fdm.min_wall', 'unknown'],
    ['fdm.trapped_volume', 'pass'],
  ])
})

test('a violation reads as measured against the limit, in the rule’s unit', () => {
  const r = dfmRows(fdm)[0]
  assert.equal(r.title, 'Overhang')
  assert.equal(r.measured, '90°')
  assert.equal(r.limit, '≤ 45°')
  assert.deepEqual(r.faces, [56])
  assert.match(r.source, /practice-derived/)
})

test('a check that could not run says why, and is never a pass', () => {
  const r = dfmRows(fdm)[1]
  assert.equal(r.title, 'Wall thickness')
  assert.equal(r.state, 'unknown')
  assert.match(r.why, /exact overlap/)
  assert.deepEqual(r.faces, [56, 57, 62])
})

test('faces to fix are red, faces that could not be checked are amber, a red face stays red', () => {
  assert.deepEqual(dfmFaceTints(fdm), { fix: [56], unknown: [57, 62] })
})

test('the summary never calls an unchecked part manufacturable', () => {
  assert.deepEqual(dfmSummary({ kind: 'violations', count: 1 }), { state: 'fix', text: '1 to fix' })
  assert.deepEqual(dfmSummary({ kind: 'inconclusive', unverifiable: 2 }), { state: 'unknown', text: '2 checks could not run' })
  assert.deepEqual(dfmSummary({ kind: 'pass' }), { state: 'pass', text: 'Every check passed' })
})

test('draft from the moulding pack reads in degrees with its minimum', () => {
  const mold = {
    pack: 'injection_molding',
    params: { pack: 'injection_molding', pull_direction: [0, 0, 1], min_draft_deg: 1 },
    verdicts: [{ rule: 'mold.draft', verdict: { kind: 'violation', witnesses: [63, 64, 65], measured: { value: 0, derivation: { kind: 'analytic' } }, limit: { value: 1, derivation: { kind: 'analytic' } } }, provenance: { kind: 'shop_practice', note: 'draft angle' } }],
    summary: { kind: 'violations', count: 1 },
  }
  const r = dfmRows(mold)[0]
  assert.deepEqual([r.title, r.measured, r.limit], ['Draft', '0°', '≥ 1°'])
})

// The shape since 2026-12-23: a rule lists each hole it measured and each
// place it could not, and says so when the part has nothing to check.
const an = { kind: 'analytic', surface_type: 'cylinder', method: 'diameter' }
const holes = {
  pack: 'cnc_3_axis',
  params: { pack: 'cnc_3_axis' },
  verdicts: [
    {
      rule: 'cnc.min_hole_diameter',
      verdict: { kind: 'violation', witnesses: [4, 9], measured: { value: 0.6, derivation: an }, limit: { value: 1, derivation: an } },
      provenance: { kind: 'shop_practice', note: 'drills below 1 mm break' },
      features: [
        { faces: [9], value: 0.6, limit: 1, verdict: 'violation', method: 'diameter' },
        { faces: [4], value: 0.8, limit: 1, verdict: 'violation', method: 'diameter' },
        { faces: [2], value: 6, limit: 1, verdict: 'pass', method: 'diameter' },
      ],
      refused: [{ faces: [7], reason: { kind: 'unsupported_topology', detail: 'its outline could not be followed' } }],
    },
    {
      rule: 'cnc.min_wall',
      verdict: { kind: 'unverifiable', regions: [51, 55], reason: { kind: 'bound_not_separating', lo: 0.02, hi: 3.0, limit: 0.8, refinement_depth: 9, converged: false } },
      provenance: { kind: 'shop_practice' },
      refused: [{ faces: [51, 55], reason: { kind: 'bound_not_separating', lo: 0.02, hi: 3.0, limit: 0.8, refinement_depth: 9, converged: false } }],
    },
    { rule: 'cnc.corner_reach', verdict: { kind: 'not_applicable', reason: 'no inside corner on this part' }, provenance: { kind: 'shop_practice' } },
  ],
  summary: { kind: 'violations', count: 1 },
}

test('every hole has its own line, worst first, and what was not judged is among them', () => {
  const r = dfmRows(holes).find((x) => x.rule === 'cnc.min_hole_diameter')
  assert.deepEqual(r.details.map((d) => [d.state, d.measured, d.faces]), [
    ['fix', '0.6 mm', [9]],
    ['fix', '0.8 mm', [4]],
    ['unknown', '', [7]],
    ['pass', '6 mm', [2]],
  ])
  assert.equal(r.counts, '2 to fix, 1 not checked, 1 fine')
  assert.match(r.details[2].why, /outline/)
})

test('a wall known only within bounds says the bounds and the limit', () => {
  const r = dfmRows(holes).find((x) => x.rule === 'cnc.min_wall')
  assert.equal(r.state, 'unknown')
  assert.equal(r.why, 'somewhere from 0.02 to 3 mm, and the limit 0.8 mm is in between')
})

test('nothing to check is its own state, last, and never a pass', () => {
  const rows = dfmRows(holes)
  assert.deepEqual([rows.at(-1).rule, rows.at(-1).state, rows.at(-1).why], ['cnc.corner_reach', 'none', 'no inside corner on this part'])
  assert.equal(dfmSummary({ kind: 'inconclusive', unverifiable: 0 }).state, 'none')
  assert.equal(dfmSummary({ kind: 'pass' }, [holes.verdicts[2]]).text, 'Every check that applies passed')
})

test('the summary of a part to fix still says what was not checked', () => {
  assert.equal(dfmSummary(holes.summary, holes.verdicts).text, '1 to fix, 2 checks not complete')
})

test('a place not judged is amber even when the same rule failed elsewhere', () => {
  assert.deepEqual(dfmFaceTints(holes), { fix: [4, 9], unknown: [7, 51, 55] })
  assert.deepEqual(dfmFocusTints(holes, 'cnc.min_hole_diameter', null), { fix: [4, 9], unknown: [7] })
  assert.deepEqual(dfmFocusTints(holes, 'cnc.min_hole_diameter', [9]), { fix: [9], unknown: [] })
})
