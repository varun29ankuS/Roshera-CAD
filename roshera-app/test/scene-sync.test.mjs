// Run: node --experimental-strip-types --test test/scene-sync.test.mjs
//
// Timeline debugging (2026-12-11, Varun: "the timeline is still iffy ...
// loaded with bugs"). After an undo, a redo, a size edit or a delete on the
// history, the server rebuilds the model and sends one `SceneSync` with the
// parts as they are now. The app cleared the WHOLE scene for it: a part the
// person had hidden came back, its colour and lock were lost, the selection
// and shown dimensions went, and every sketch vanished from the tree (the
// sketch list was cleared and never fetched again on this path).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { sceneSyncBatch } from '../src/lib/scene-sync.ts'

const here = dirname(fileURLToPath(import.meta.url))
const bridge = readFileSync(join(here, '../src/lib/ws-bridge.ts'), 'utf8')

function part(id, overrides = {}) {
  return {
    id,
    name: `Part ${id}`,
    objectType: 'box',
    mesh: { vertices: new Float32Array([1]), indices: new Uint32Array([0]), normals: new Float32Array([0]) },
    material: { color: '#b3b3bf', metalness: 0.1, roughness: 0.8, opacity: 1 },
    position: [0, 0, 0],
    rotation: [0, 0, 0],
    scale: [1, 1, 1],
    visible: true,
    locked: false,
    ...overrides,
  }
}

test('a part the person hid, locked or coloured keeps that through a sync; its geometry is the server\'s', () => {
  const mine = part('a', { visible: false, locked: true, material: { color: '#ff0000', metalness: 0, roughness: 1, opacity: 1 } })
  const current = new Map([['a', mine]])
  const fresh = part('a', { mesh: { vertices: new Float32Array([9]), indices: new Uint32Array([0]), normals: new Float32Array([0]) } })
  const { upserts, deletes } = sceneSyncBatch(current, [fresh])
  assert.deepEqual(deletes, [])
  assert.equal(upserts.length, 1)
  assert.equal(upserts[0].visible, false, 'still hidden')
  assert.equal(upserts[0].locked, true, 'still locked')
  assert.equal(upserts[0].material.color, '#ff0000', 'still red')
  assert.equal(upserts[0].mesh.vertices[0], 9, 'the rebuilt geometry is taken')
})

test('a part the rebuild no longer has is deleted; a new one comes as sent', () => {
  const current = new Map([['a', part('a')], ['gone', part('gone')]])
  const { upserts, deletes } = sceneSyncBatch(current, [part('a'), part('new', { visible: true })])
  assert.deepEqual(deletes, ['gone'])
  assert.deepEqual(upserts.map((o) => o.id), ['a', 'new'])
})

test('the SceneSync frame updates the scene in place and fetches the sketches again', () => {
  const start = bridge.indexOf("case 'SceneSync': {")
  assert.ok(start > 0, 'the bridge handles SceneSync')
  const handler = bridge.slice(start, bridge.indexOf('break', start))
  assert.doesNotMatch(handler, /clearScene\(\)/, 'no wholesale clear for a live rebuild')
  assert.match(handler, /sceneSyncBatch\(/, 'the frame becomes deletes + upserts')
  assert.match(handler, /applyObjectBatch\(/, 'applied as one batch (which prunes selection and dimensions of deleted parts)')
  assert.match(handler, /hydrateSketches/, 'the sketch list is fetched again')
})
