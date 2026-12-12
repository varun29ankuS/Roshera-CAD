// Run: node --experimental-strip-types --test test/in-flight.test.mjs
//
// Measured 2026-12-12 on a document switch: every step picture in the history
// strip was fetched twice, ~50 ms apart (896 requests in 15 s). A loader that
// two callers start for the same thing shares ONE request; once it settles,
// a later caller starts a fresh one.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { shareInFlight } from '../src/lib/in-flight.ts'

test('two callers for the same key share one request', async () => {
  const map = new Map()
  let started = 0
  const load = () => {
    started += 1
    return new Promise((res) => setTimeout(() => res('picture'), 5))
  }
  const [a, b] = await Promise.all([shareInFlight(map, 'k', load), shareInFlight(map, 'k', load)])
  assert.equal(started, 1)
  assert.equal(a, 'picture')
  assert.equal(b, 'picture')
  assert.equal(map.size, 0, 'a settled request is forgotten')
})

test('different keys are different requests', async () => {
  const map = new Map()
  let started = 0
  const load = () => Promise.resolve(++started)
  await Promise.all([shareInFlight(map, 'a', load), shareInFlight(map, 'b', load)])
  assert.equal(started, 2)
})

test('a failed request is forgotten too, so the next caller tries again', async () => {
  const map = new Map()
  let started = 0
  const fail = () => {
    started += 1
    return Promise.reject(new Error('HTTP 503'))
  }
  await assert.rejects(shareInFlight(map, 'k', fail))
  await assert.rejects(shareInFlight(map, 'k', fail))
  assert.equal(started, 2)
  assert.equal(map.size, 0)
})
