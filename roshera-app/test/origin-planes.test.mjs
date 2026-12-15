// Run: node --experimental-strip-types --test test/origin-planes.test.mjs
//
// Varun 2026-12-15: "why is the yz plane shown in the negative direction and
// not in the positive direction when selecting for sketch?" Each plane's pick
// tile is a square in its local first quadrant, turned onto its plane; YZ's
// turn (90 degrees about Y) took the square's X side to -Z, so the tile sat in
// +Y / -Z. Every tile sits in its plane's POSITIVE quadrant.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import * as THREE from 'three'
import { ORIGIN_PLANES } from '../src/lib/origin-planes.ts'

const centre = (rotation) => new THREE.Vector3(0.5, 0.5, 0).applyEuler(new THREE.Euler(...rotation))
const near = (v, w) => Math.abs(v - w) < 1e-9

test('each plane tile sits in its positive quadrant', () => {
  const at = Object.fromEntries(ORIGIN_PLANES.map((p) => [p.id, centre(p.rotation)]))
  assert.ok(at.xy.x > 0 && at.xy.y > 0 && near(at.xy.z, 0), `xy ${at.xy.toArray()}`)
  assert.ok(at.xz.x > 0 && at.xz.z > 0 && near(at.xz.y, 0), `xz ${at.xz.toArray()}`)
  assert.ok(at.yz.y > 0 && at.yz.z > 0 && near(at.yz.x, 0), `yz ${at.yz.toArray()}`)
})

test('the viewport draws the tiles from that table', async () => {
  const { readFileSync } = await import('node:fs')
  const vp = readFileSync(new URL('../src/components/viewport/OriginPlanes.tsx', import.meta.url), 'utf8')
  assert.match(vp, /ORIGIN_PLANES\.map\(/)
})
