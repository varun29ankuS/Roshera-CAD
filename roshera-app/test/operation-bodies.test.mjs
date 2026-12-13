// Run: node --experimental-strip-types --test test/operation-bodies.test.mjs
//
// The modelling operations' request bodies, built once (2026-12-12): the
// commit sends them to the operation's endpoint, the preview sends the very
// same body to POST /api/geometry/preview with its op -- the server reads
// both into one plan (api-server main.rs fillet_plan, mirror_plan, ...).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { bodies, previewBody, PREVIEW_OP } from '../src/lib/operation-bodies.ts'

const here = dirname(fileURLToPath(import.meta.url))
const read = (...p) => readFileSync(join(here, '..', 'src', ...p), 'utf8').replace(/\r\n/g, '\n')

test('each body is the wire shape its endpoint reads', () => {
  assert.deepEqual(bodies.fillet('p', [3, 4], 2), { object: 'p', edges: [3, 4], radius: 2 })
  assert.deepEqual(bodies.filletVariable('p', [3, 4], [1, 2]), { object: 'p', edges: [3, 4], radii: [1, 2] })
  assert.deepEqual(bodies.filletLinear('p', [3], 1, 2), { object: 'p', edges: [3], radius: { kind: 'linear', start: 1, end: 2 } })
  assert.deepEqual(bodies.filletStations('p', [3], [[0, 1], [1, 2]]), { object: 'p', edges: [3], radius: { kind: 'variable', samples: [[0, 1], [1, 2]] } })
  assert.deepEqual(bodies.chamfer('p', [3], 0.5), { object: 'p', edges: [3], distance: 0.5 })
  assert.deepEqual(bodies.shell('p', 1), { object: 'p', thickness: 1 })
  assert.deepEqual(bodies.mirror('p', 'yz'), { object: 'p', plane_origin: [0, 0, 0], plane_normal: [1, 0, 0] })
  assert.deepEqual(bodies.mirror('p', 'xz').plane_normal, [0, 1, 0])
  assert.deepEqual(bodies.linearPattern('p', 'y', 15, 3), { object: 'p', direction: [0, 1, 0], spacing: 15, count: 3 })
  assert.deepEqual(bodies.circularPattern('p', 'z', 6, Math.PI), { object: 'p', axis_origin: [0, 0, 0], axis: [0, 0, 1], count: 6, total_angle: Math.PI })
})

test('a preview is the commit body plus the op the server names', () => {
  assert.deepEqual(previewBody(PREVIEW_OP.linearPattern, bodies.linearPattern('p', 'x', 10, 2)), {
    object: 'p',
    direction: [1, 0, 0],
    spacing: 10,
    count: 2,
    op: 'pattern/linear',
  })
  // The server's op names (main.rs preview_operation).
  const server = read('..', '..', 'roshera-backend', 'api-server', 'src', 'main.rs')
  for (const op of Object.values(PREVIEW_OP)) {
    assert.match(server, new RegExp(`"${op.replace('/', '\\/')}" => \\{?\\s*PreviewPlan::`), `the server previews ${op}`)
  }
})

test('the commits send these bodies; none is built by hand', () => {
  const actions = read('lib', 'model-actions.ts')
  for (const b of ['fillet', 'filletVariable', 'filletLinear', 'filletStations', 'chamfer', 'shell', 'mirror', 'linearPattern', 'circularPattern']) {
    assert.match(actions, new RegExp(`JSON\\.stringify\\(bodies\\.${b}\\(`), `${b} commits the shared body`)
  }
  assert.doesNotMatch(actions, /radius: \{ kind: '(linear|variable)'/, 'no hand-built fillet body')
  assert.doesNotMatch(actions, /plane_normal,\n/, 'no hand-built mirror body')
})
