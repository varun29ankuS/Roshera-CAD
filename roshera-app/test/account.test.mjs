// Run: node --experimental-strip-types --test test/account.test.mjs
//
// Signing out, changing a password and making the first account, against a
// server played by a function: what is sent, and what the browser keeps.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const kept = new Map()
globalThis.localStorage = {
  getItem: (k) => kept.get(k) ?? null,
  setItem: (k, v) => kept.set(k, v),
  removeItem: (k) => kept.delete(k),
}
let answer = () => [200, {}]
const sent = []
const server = async (url, init = {}) => {
  sent.push({ url: String(url), init, body: init.body ? JSON.parse(init.body) : null })
  const [status, body] = answer(String(url))
  return new Response(JSON.stringify(body), { status })
}
globalThis.window = { fetch: server, location: { origin: 'http://127.0.0.1:9123' } }
// Vite fills import.meta.env; under node it is given the empty one of a build.
const here = dirname(fileURLToPath(import.meta.url))
const text = readFileSync(join(here, '../src/lib/auth.ts'), 'utf8').replaceAll('import.meta.env.VITE_API_URL', "''")
const { stripTypeScriptTypes } = await import('node:module')
const auth = await import('data:text/javascript,' + encodeURIComponent(stripTypeScriptTypes(text)))

async function signedIn() {
  sent.length = 0
  answer = () => [200, { success: true, token: 'T', refresh_token: 'R' }]
  assert.ok((await auth.login('asha', 'x')).success)
  sent.length = 0
}

test('signing out ends the session on the server and forgets it here', async () => {
  await signedIn()
  answer = () => [200, { success: true }]
  assert.equal(await auth.signOut(), true)
  assert.match(sent[0].url, /\/api\/auth\/logout$/)
  assert.equal(sent[0].init.headers.Authorization, 'Bearer T')
  assert.equal(auth.isAuthenticated(), false)
  assert.equal(kept.size, 0)
})

test('a server that does not confirm is said, and this browser still forgets', async () => {
  for (const reply of [[500, {}], [200, { success: false, error: 'LOGOUT_NOT_DURABLE' }]]) {
    await signedIn()
    answer = () => reply
    assert.equal(await auth.signOut(), false)
    assert.equal(auth.isAuthenticated(), false)
  }
  await signedIn()
  answer = () => {
    throw new Error('offline')
  }
  assert.equal(await auth.signOut(), false)
  assert.equal(auth.isAuthenticated(), false)
})

test('a session the server already ended counts as signed out', async () => {
  await signedIn()
  answer = () => [200, { success: false, error: 'INVALID_TOKEN' }]
  assert.equal(await auth.signOut(), true)
})

test('a wrong current password is told and does not end the session', async () => {
  await signedIn()
  answer = () => [401, { success: false, message: 'Current password is incorrect' }]
  const wrong = await auth.changePassword('old', 'new')
  assert.deepEqual(wrong, { success: false, error: 'Current password is incorrect' })
  assert.equal(sent.length, 1, 'no refresh and no second try')
  assert.ok(auth.isAuthenticated())
  answer = () => [200, { success: true }]
  assert.ok((await auth.changePassword('old', 'new')).success)
  assert.deepEqual(sent.at(-1).body, { current_password: 'old', new_password: 'new' })
})

test('the first account is made and signed in with; a refusal keeps its code', async () => {
  auth.logout()
  sent.length = 0
  answer = (url) => (url.endsWith('/setup') ? [200, { needs_first_account: true, one_account: true }] : [200, { success: true, token: 'T' }])
  assert.deepEqual(await auth.accountSetup(), { first: true, only: true })
  assert.ok((await auth.createFirstAccount('asha', 'x')).success)
  assert.deepEqual(sent.map((s) => s.url.split('/').at(-1)), ['setup', 'register', 'login'])
  assert.ok(auth.isAuthenticated())
  answer = () => [200, { success: false, error: 'WEAK_PASSWORD' }]
  assert.equal((await auth.createFirstAccount('asha', 'x')).error, 'WEAK_PASSWORD')
  answer = () => [404, {}]
  assert.deepEqual(await auth.accountSetup(), { first: false, only: false }, 'an older server gets the sign-in form')
  auth.logout()
})

test('every account command is in the palette and reach the screen', () => {
  const src = (p) => readFileSync(join(here, '../src', p), 'utf8')
  for (const id of ['account.password', 'account.agent-keys', 'account.sign-out']) {
    assert.ok(src('lib/commands/catalog.ts').includes(`id: '${id}'`), id)
    assert.ok(src('lib/commands/app.ts').includes(`'${id}': () =>`), id)
  }
  assert.ok(src('App.tsx').includes('<PasswordDialog />'))
  assert.ok(src('App.tsx').includes('<AgentKeysDialog />'))
})
