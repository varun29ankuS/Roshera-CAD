// Run: node --experimental-strip-types --test test/agent-keys.test.mjs
//
// Making, listing and ending an agent's key, against a server played by a
// function: what is asked of it, and what is told when it says no.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const sent = []
let answer = () => [200, {}]
globalThis.fetch = async (url, init = {}) => {
  sent.push({ url: String(url), method: init.method ?? 'GET', body: init.body ? JSON.parse(init.body) : null })
  const [status, body] = answer()
  return new Response(JSON.stringify(body), { status })
}
const { listAgentKeys, makeAgentKey, endAgentKey, keyLife, KEY_LIVES } = await import('../src/lib/agent-keys.ts')

const key = (over) => ({ id: 'a', name: 'n', prefix: 'rk_1', created_at: '2026-12-01T00:00:00Z', last_used: null, expires_at: null, active: true, ...over })

test('the list leaves out ended keys and puts the newest first', async () => {
  answer = () => [200, { success: true, keys: [key({ id: 'old' }), key({ id: 'gone', active: false }), key({ id: 'new', created_at: '2026-12-05T00:00:00Z' })] }]
  const got = await listAgentKeys()
  assert.deepEqual(got.ok && got.value.map((k) => k.id), ['new', 'old'])
  assert.equal(sent.at(-1).url, '/api/auth/keys')
})

test('a key says whose it is only when that was typed in', async () => {
  answer = () => [200, { success: true, key: 'SECRET' }]
  assert.deepEqual(await makeAgentKey(' Laptop ', ' opus ', 90), { ok: true, value: 'SECRET' })
  assert.deepEqual(sent.at(-1).body, { name: 'Laptop', expires_in_days: 90, principal: { kind: 'agent', model: 'opus' } })
  await makeAgentKey('Script', '  ', null)
  assert.deepEqual(sent.at(-1).body, { name: 'Script' })
  assert.ok(KEY_LIVES.some((l) => l.days === null))
})

test("the server's own words are shown when it refuses", async () => {
  answer = () => [400, { success: false, message: 'Key name must be 1–64 characters' }]
  assert.deepEqual(await makeAgentKey('', '', 30), { ok: false, error: 'Key name must be 1–64 characters' })
  answer = () => [500, { success: false }]
  assert.deepEqual(await endAgentKey('a/b'), { ok: false, error: 'The key still works. (500)' })
  assert.deepEqual([sent.at(-1).method, sent.at(-1).url], ['DELETE', '/api/auth/keys/a%2Fb'])
  answer = () => [200, { success: true }]
  assert.equal((await makeAgentKey('x', '', 30)).ok, false, 'a yes without a key is not a key')
  answer = () => {
    throw new Error('offline')
  }
  assert.match((await listAgentKeys()).error, /Can't reach/)
})

test('a key that ran out is not called running', () => {
  const now = Date.parse('2026-12-30T00:00:00Z')
  assert.match(keyLife(key({ expires_at: '2026-12-29T00:00:00Z' }), now), /^never used · ended /)
  assert.match(keyLife(key({ expires_at: '2027-01-29T00:00:00Z', last_used: '2026-12-20T00:00:00Z' }), now), /^last used .* · ends /)
  assert.match(keyLife(key({}), now), /no end date$/)
})

test("the app's own agent, by the name the server gives its key, is not in the list", async () => {
  const server = readFileSync(new URL('../../roshera-backend/api-server/src/goose_acp.rs', import.meta.url), 'utf8')
  const given = /provision_api_key\(\s*&auth_info\.user_id,\s*"([^"]+)"/.exec(server)?.[1]
  assert.ok(given)
  answer = () => [200, { success: true, keys: [key({ id: 'own', name: given }), key({ id: 'mine' })] }]
  const got = await listAgentKeys()
  assert.deepEqual(got.ok && got.value.map((k) => k.id), ['mine'])
})
