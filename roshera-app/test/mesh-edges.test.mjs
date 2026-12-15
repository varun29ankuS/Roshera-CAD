// Run: node --experimental-strip-types --test test/mesh-edges.test.mjs
//
// Varun 2026-12-15: "whats the visual feedback for the user?" With Fillet
// open (edge picking) the part's edges did not light up under the cursor --
// the hover held only a triangle, and the edge was resolved on the server
// after the click. Every triangle carries its kernel face id, so where two
// faces' triangles meet is a real edge of the part: those seams are found
// once per part, and the one nearest the cursor lights up.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { faceSeams, nearestSeam } from '../src/lib/mesh-edges.ts'

// Two faces of a unit cube's corner: the floor z=0 (face 1) and the wall
// y=0 (face 2), meeting along x from 0 to 1 at y=0, z=0.
const positions = [
  0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0, // floor
  0, 0, 0, 1, 0, 0, 1, 0, 1, 0, 0, 1, // wall
]
const indices = [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]
const faceIds = [1, 1, 2, 2]

test('where two faces meet is a seam, chained into a line', () => {
  const seams = faceSeams(positions, indices, faceIds)
  assert.deepEqual([...seams.keys()], ['1|2'])
  const chain = seams.get('1|2')[0]
  const pts = []
  for (let i = 0; i < chain.length; i += 3) pts.push([chain[i], chain[i + 1], chain[i + 2]])
  assert.deepEqual(pts.sort((a, b) => a[0] - b[0]), [[0, 0, 0], [1, 0, 0]])
})

test('the seam nearest a point within reach is the one to light up', () => {
  const seams = faceSeams(positions, indices, faceIds)
  assert.equal(nearestSeam(seams, [0.5, 0.05, 0], 0.1)?.key, '1|2', 'near the edge, on the floor')
  assert.equal(nearestSeam(seams, [0.5, 0.6, 0], 0.1), null, 'the middle of the floor: no edge')
})
