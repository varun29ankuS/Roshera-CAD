// Run: node --experimental-strip-types --test test/document-switching.test.mjs
//
// Varun 2026-12-22: "the new tab and old tabs are extremely buggy". A tab
// click while another document was loading was dropped, a slow answer to the
// document list could pull the app back to the tab just left, the old
// document's part stayed on screen under the new tab's name, "+" pressed
// twice made two documents, and every return to a tab lost the view.
//
// These run the REAL document store against a fake server.
import { test, beforeEach } from 'node:test'
import assert from 'node:assert/strict'
import { register } from 'node:module'
import { pathToFileURL } from 'node:url'

const stub = {
  '@/lib/documents-api': `const s = globalThis.__srv
    export const listDocuments = () => s.list(); export const openDocument = (id) => s.open(id)
    export const createDocument = (n) => s.create(n); export const renameDocument = async (id, name) => ({ id, name, active: false, createdAt: 1 })`,
  '@/lib/ws-bridge': `const s = globalThis.__srv
    export const leaveScene = () => s.log.push('leave-scene'); export const refreshSceneFromServer = () => s.scene()`,
  '@/lib/blackboard-api': `export const enterNotebook = async () => {}; export const flushNotebook = async () => {}`,
  '@/lib/acp-blackboard': `export const establishAcpSession = async () => {}; export const getAcpSessionId = () => null; export const resetAcpClient = () => {}`,
}
const root = pathToFileURL(process.cwd().replace(/\\/g, '/') + '/src/').href
register('data:text/javascript,' + encodeURIComponent(`
  const stub = ${JSON.stringify(stub)}, root = ${JSON.stringify(root)}
  export async function resolve(s, c, n) {
    if (stub[s]) return { url: 'stub:' + s, shortCircuit: true }
    if (s.startsWith('@/')) return n(root + s.slice(2) + '.ts', c)
    return n(s, c)
  }
  export async function load(u, c, n) {
    if (u.startsWith('stub:')) return { format: 'module', source: stub[u.slice(5)], shortCircuit: true }
    return n(u, c)
  }`))

const gate = () => { let open; const p = new Promise((r) => { open = r }); return { p, open } }
const tick = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
const srv = (globalThis.__srv = {
  log: [], docs: [], active: 'a', openGate: {}, made: 0,
  snapshot() { return this.docs.map((id, i) => ({ id, name: id, createdAt: i, active: id === this.active })) },
  async list() { return this.snapshot() },
  async open(id) { this.log.push('open ' + id); if (this.openGate[id]) await this.openGate[id].p; this.active = id },
  async create() { const id = 'new' + ++this.made; this.docs.push(id); return { id, name: 'Untitled', createdAt: 9, active: false } },
  async scene() { this.log.push('scene of ' + this.active) },
})
const { useDocumentStore } = await import('../src/stores/document-store.ts')
const { keepDocumentView, returnToDocumentView, bindLiveView } = await import('../src/lib/document-views.ts')
const shown = () => useDocumentStore.getState().documents.find((d) => d.active)?.id

beforeEach(async () => {
  Object.assign(srv, { docs: ['a', 'b', 'c'], active: 'a', openGate: {}, log: [], made: 0 })
  srv.list = async () => srv.snapshot()
  useDocumentStore.setState({ switchingId: null, wantedId: null })
  await useDocumentStore.getState().refresh()
  srv.log.length = 0
})

test('the last tab clicked is the one you end up in, however slow the first was', async () => {
  const s = useDocumentStore.getState()
  srv.openGate.b = gate()
  const first = s.switchTo('b')
  await tick()
  const second = s.switchTo('c')
  assert.equal(useDocumentStore.getState().wantedId, 'c', 'the click shows at once')
  srv.openGate.b.open()
  await Promise.all([first, second])
  assert.equal(srv.active, 'c')
  assert.equal(shown(), 'c')
  assert.equal(useDocumentStore.getState().switchingId, null)
  assert.equal(useDocumentStore.getState().wantedId, null)
})

test('changing your mind back to the tab you came from works too', async () => {
  const s = useDocumentStore.getState()
  srv.openGate.b = gate()
  const first = s.switchTo('b')
  await tick()
  const back = s.switchTo('a')
  srv.openGate.b.open()
  await Promise.all([first, back])
  assert.equal(shown(), 'a')
  assert.equal(srv.active, 'a')
})

test('clicks passed over on the way are never opened and never reported as failures', async () => {
  const s = useDocumentStore.getState()
  srv.docs.push('d')
  await s.refresh()
  srv.openGate.b = gate()
  const all = [s.switchTo('b')]
  await tick()
  all.push(s.switchTo('c'), s.switchTo('d'))
  srv.openGate.b.open()
  assert.ok((await Promise.all(all)).every((r) => r.success))
  assert.deepEqual(srv.log.filter((l) => l.startsWith('open')), ['open b', 'open d'])
})

test('a waiting tab still opens when the one before it fails', async () => {
  const s = useDocumentStore.getState()
  const slow = gate()
  const open = srv.open
  srv.open = async function (id) { if (id === 'b') { await slow.p; throw new Error('no such history') } return open.call(this, id) }
  const first = s.switchTo('b')
  await tick()
  const second = s.switchTo('c')
  slow.open()
  assert.equal((await first).success, false)
  assert.equal((await second).success, true)
  srv.open = open
  assert.equal(shown(), 'c')
})

test('an old answer to the document list cannot pull the app back to the tab just left', async () => {
  const s = useDocumentStore.getState()
  const slow = gate()
  const stale = srv.snapshot() // still says 'a'
  let calls = 0
  srv.list = async () => { if (calls++ === 0) { await slow.p; return stale } return srv.snapshot() }
  const asked = s.refresh() // the window was looked at again
  await tick()
  await s.switchTo('b')
  assert.equal(shown(), 'b')
  const epoch = useDocumentStore.getState().epoch
  slow.open()
  await asked
  assert.equal(shown(), 'b', 'the tab strip')
  assert.equal(useDocumentStore.getState().epoch, epoch, 'no panel is reloaded for it')
})

test('the part of the document being left is off the screen before the next one loads', async () => {
  await useDocumentStore.getState().switchTo('b')
  const leave = srv.log.indexOf('leave-scene')
  assert.ok(leave > srv.log.indexOf('open b'), 'never before the server confirmed')
  assert.ok(leave >= 0 && leave < srv.log.indexOf('scene of b'))
})

test('pressing + twice makes one document, and + works while another tab loads', async () => {
  const s = useDocumentStore.getState()
  await Promise.all([s.createAndSwitch(), s.createAndSwitch()])
  assert.equal(srv.made, 1)
  assert.equal(shown(), 'new1')
  srv.openGate.b = gate()
  const loading = s.switchTo('b')
  await tick()
  const made = s.createAndSwitch()
  await tick()
  srv.openGate.b.open()
  await loading
  assert.equal((await made).success, true)
  assert.equal(shown(), 'new2')
})

test('each document keeps the view it was left with', () => {
  let live = 'from the front'
  const applied = []
  const stop = bindLiveView({ read: () => live, show: (v) => applied.push(v) })
  keepDocumentView('a')
  live = 'from above'
  keepDocumentView('b')
  assert.equal(returnToDocumentView('a'), true)
  assert.equal(returnToDocumentView('c'), false, 'never seen: the caller fits it instead')
  assert.deepEqual(applied, ['from the front'])
  stop()
  assert.equal(returnToDocumentView('a'), false, 'no viewport to show it in')
})
