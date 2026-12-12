// Run: node --experimental-strip-types --test test/blackboard-delta.test.mjs
//
// Found live 2026-12-12: after the server's active document changed, the
// scratch document received all 341 notes of Varun's own notebook, and the
// 341 POSTs used up the per-user write budget -- every request after that,
// sketch commands included, came back 429, and the retries (one per save,
// plus a "Scene sync failed (HTTP 429)" line per failure, itself a write)
// kept it at zero until the tab closed.
//
// First principles (Varun: "events have to have id's please"): every event
// carries its own id from where it is born; "new" means "an id the baseline
// does not hold", never "past the baseline's length"; the baseline starts
// from what the store started with; a write is retried only when the failure
// can pass, and then after a pause.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isTransient, newEvents, retryDelayMs, withEventIds } from '../src/lib/blackboard-delta.ts'

const add = (id, lineId, at = 1) => ({ id, kind: 'add', lineId, text: lineId, author: 'user', at, index: 0 })
const edit = (id, lineId, at = 2) => ({ id, kind: 'edit', lineId, before: 'a', after: 'b', at })
const del = (id, lineId, at = 3) => ({ id, kind: 'delete', lineId, text: 'x', at, index: 0 })

test('a cached notebook is not new: nothing in the baseline is ever sent again', () => {
  const cached = [add('e1', 'a'), add('e2', 'b'), edit('e3', 'a')]
  assert.deepEqual(newEvents(cached, cached), [])
})

test('only an event whose id the baseline does not hold is new -- whatever the logs\' lengths', () => {
  const otherDoc = Array.from({ length: 341 }, (_, i) => add(`o${i}`, `l${i}`))
  const fresh = add('fresh', 'n')
  assert.deepEqual(newEvents(otherDoc, [...otherDoc, fresh]), [fresh])
  const server = [add('s1', 'a'), add('s2', 'b')]
  // A position diff would send everything past index 2 of the other log.
  assert.deepEqual(newEvents(server, [...otherDoc, fresh]).length, 342)
  assert.deepEqual(newEvents([...server, ...otherDoc], [...otherDoc, fresh]), [fresh])
  // A longer baseline than the log does not hide a new event.
  assert.deepEqual(newEvents([...server, add('s3', 'c'), add('s4', 'd')], [...server, fresh]), [fresh])
})

test('new events keep their log order', () => {
  const next = [add('a1', 'a'), edit('a2', 'a'), del('a3', 'a')]
  assert.deepEqual(newEvents([add('a1', 'a')], next), [edit('a2', 'a'), del('a3', 'a')])
})

test('an event stored before ids existed gets the stable id the server gives it', () => {
  const old = [
    { kind: 'add', lineId: 'bb-x', text: 'k', author: 'user', at: 5, index: 0 },
    { kind: 'edit', lineId: 'bb-x', before: 'k', after: 'kept', at: 6 },
    edit('kept-id', 'bb-x', 7),
  ]
  const ided = withEventIds(old)
  // The same derivation as api-server `with_legacy_event_ids`.
  assert.deepEqual(ided.map((e) => e.id), ['legacy-0-add-bb-x-5', 'legacy-1-edit-bb-x-6', 'kept-id'])
  assert.deepEqual(withEventIds(old).map((e) => e.id), ided.map((e) => e.id), 'stable')
  assert.equal(old[0].id, undefined, 'the input is not changed')
})

test('only a failure that can pass is retried', () => {
  for (const s of [0, 408, 429, 500, 502, 503]) assert.equal(isTransient(s), true, `${s} can pass`)
  // A definite answer: retrying cannot change it, and retrying it forever
  // would hold up every write queued behind it.
  for (const s of [400, 401, 403, 404, 409, 422]) assert.equal(isTransient(s), false, `${s} is final`)
})

test('a failed write waits, longer each time, and honours the server\'s Retry-After', () => {
  assert.equal(retryDelayMs(1, null), 2500)
  assert.equal(retryDelayMs(2, null), 5000)
  assert.equal(retryDelayMs(3, null), 10000)
  assert.equal(retryDelayMs(10, null), 30000, 'capped')
  assert.equal(retryDelayMs(1, '12'), 12000, 'Retry-After in seconds')
  assert.equal(retryDelayMs(1, 'nonsense'), 2500)
  // Under a rate limit the adapter asks a handful of times a minute, so its
  // retries cannot keep the server's budget empty.
  const firstMinute = [1, 2, 3, 4, 5].reduce((t, n) => t + retryDelayMs(n, null), 0)
  assert.ok(firstMinute >= 60000, `five retries span ${firstMinute} ms`)
})

// The adapter and the store wire these in.
const here = dirname(fileURLToPath(import.meta.url))
const read = (p) => readFileSync(join(here, '../src', p), 'utf8')
const api = read('lib/blackboard-api.ts')
const store = read('stores/blackboard-store.ts')
const docs = read('stores/document-store.ts')

test('every event the app makes carries an id, and every loaded log gets one', () => {
  for (const kind of ['add', 'edit', 'delete']) {
    assert.match(store, new RegExp(`\\{ id: newEventId\\(\\), kind: '${kind}'`), `${kind} events are born with an id`)
  }
  assert.match(store, /withEventIds\(parsed\.events\)/, 'the cache loads with ids')
  assert.match(api, /withEventIds\(/, 'server and cache snapshots load with ids')
})

test('the notebook adapter sends ids, diffs by id, backs off, and starts from the store', () => {
  assert.match(api, /newEvents\(prev\.events, next\.events\)/)
  assert.doesNotMatch(api, /next\.events\.slice\(prev\.events\.length\)/, 'no positional diff left')
  assert.match(api, /eventId/, 'every write names its event')
  assert.match(api, /retryDelayMs\(/)
  assert.match(api, /isTransient\(/)
  assert.match(api, /lastApplied = \{ lines: state\.lines, events: state\.events \}/, 'the baseline starts from the store')
})

test('a change of document never carries queued writes into the new document', () => {
  assert.match(api, /export async function enterNotebook\(/)
  assert.match(api, /export async function flushNotebook\(/)
  assert.match(docs, /await flushNotebook\(\)[\s\S]*await openDocument\(id\)/, 'own switch: flush before the server switches')
  assert.match(docs, /enterNotebook\(\)/, 'every change of document drops what is still queued')
})
