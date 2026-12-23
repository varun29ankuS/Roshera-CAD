// Run: node --experimental-strip-types --test test/dfm-checks.test.mjs
//
// The DFM workspace's checks on the ribbon (Varun 2026-12-15: "no ribbons for
// ... DFM?"). Each check a manufacturing engineer looks for -- draft, wall
// thickness, overhang, hole depth, tool access -- is one or more of the
// kernel's rules, in whichever process checks it. A check on the ribbon shows
// that rule's finding on the part when the report has it, and otherwise says
// which process checks it: it never invents a verdict the kernel did not give.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { DFM_CHECK_LIST, rulesOf, checkFinding, checkRefusal, processesFor } = await import('../src/lib/dfm-checks.ts')
const { RULES, DFM_PROCESSES } = await import('../src/lib/dfm.ts')

const v = (rule, kind) => ({
  rule,
  verdict:
    kind === 'pass'
      ? { kind: 'pass', margin: { value: 1 } }
      : kind === 'fix'
        ? { kind: 'violation', witnesses: [3], measured: { value: 1 }, limit: { value: 2 } }
        : kind === 'none'
          ? { kind: 'not_applicable', reason: 'no hole on this part' }
          : { kind: 'unverifiable', regions: [5], reason: { kind: 'unsupported_topology' } },
  provenance: { kind: 'shop_practice' },
})

test("every rule the kernel reports belongs to exactly one check on the ribbon", () => {
  for (const rule of Object.keys(RULES)) {
    const owners = DFM_CHECK_LIST.filter(([id]) => rulesOf(id).includes(rule))
    assert.equal(owners.length, 1, `${rule}: ${owners.map(([id]) => id).join(', ')}`)
  }
  for (const [id] of DFM_CHECK_LIST) assert.ok(rulesOf(id).length > 0, `${id} checks something`)
})

test("a check shows its finding when the report has it -- the one to fix first", () => {
  const casting = { pack: 'casting', verdicts: [v('cast.draft', 'pass'), v('cast.min_wall', 'pass'), v('cast.max_wall', 'fix')], summary: { kind: 'violations', count: 1 } }
  assert.equal(checkFinding(casting, 'wall'), 'cast.max_wall', 'the wall that breaks the rule, not the one that passes')
  assert.equal(checkFinding(casting, 'draft'), 'cast.draft')
  const fdm = { pack: 'fdm', verdicts: [v('fdm.min_wall', 'unknown'), v('fdm.overhang', 'fix')], summary: { kind: 'violations', count: 1 } }
  assert.equal(checkFinding(fdm, 'wall'), 'fdm.min_wall', 'could not be checked: still the finding to show')
  assert.equal(checkFinding(fdm, 'draft'), null)
  assert.equal(checkFinding(null, 'draft'), null)
  const plain = { pack: 'casting', verdicts: [v('cast.max_wall', 'none'), v('cast.min_wall', 'pass')], summary: { kind: 'pass' } }
  assert.equal(checkFinding(plain, 'wall'), 'cast.min_wall', 'a rule with something to say goes before one with nothing')
})

test("a check the report does not hold says which process checks it", () => {
  assert.equal(checkRefusal(null, 'draft'), 'Run a check first (Process › Run check)')
  const fdm = { pack: 'fdm', verdicts: [v('fdm.overhang', 'fix')], summary: { kind: 'violations', count: 1 } }
  assert.equal(checkRefusal(fdm, 'draft'), '3D printing (FDM) does not check this: Die casting or Injection moulding does')
  assert.equal(checkRefusal(fdm, 'overhang'), null)
  const label = (pack) => DFM_PROCESSES.find((p) => p.pack === pack).label
  assert.deepEqual(processesFor('tool-access'), [label('cnc_3_axis')])
  assert.deepEqual(processesFor('wall').length, 5, 'wall thickness is checked by five processes')
})
