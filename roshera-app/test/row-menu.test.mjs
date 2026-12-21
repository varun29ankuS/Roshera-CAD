// Run: node --experimental-strip-types --test test/row-menu.test.mjs
//
// Blackboard round B3 (2026-12-21): right-click on every row kind, as in
// states.html part 3. The menu is a pure model so its rules are testable:
// an item that needs something the server does not send yet is greyed out
// and SAYS why; a key is shown only where it is bound (and the binding is
// tested here); a plan edit that would change nothing is greyed.
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { rowMenu, menuKey, retryValue, askWhyText } = await import('../src/lib/row-menu.ts')

const byId = (menu) => Object.fromEntries(menu.items.map((i) => [i.id, i]))
const base = { title: 'Fillet 4 edges', value: 'R5', hasDetail: false }

test('a done row: the three step actions wait for the timeline step, and say so', () => {
  const m = rowMenu({ ...base, kind: 'done' })
  assert.equal(m.header, 'Fillet · 4 edges · R5')
  const it = byId(m)
  for (const id of ['show-step', 'edit-step', 'undo-to']) {
    assert.equal(it[id].enabled, false, id)
    assert.match(it[id].why, /timeline step/, id)
  }
  assert.equal(it['copy-value'].enabled, true)
  assert.equal(it['copy-value'].label, 'Copy the value R5')
  assert.equal(it['copy-value'].shortcut, 'Ctrl+C')
  assert.equal(it['ask-why'].enabled, true)
})

test('a row that knows its step: show it; edit it once the timeline names the feature; undo-to waits for the server', () => {
  const looking = byId(rowMenu({ ...base, kind: 'done', sequence: 9, feature: 'looking' }))
  assert.equal(looking['show-step'].enabled, true)
  assert.equal(looking['edit-step'].enabled, false)
  assert.match(looking['edit-step'].why, /Looking up/)
  const found = byId(rowMenu({ ...base, kind: 'done', sequence: 9, feature: 'found' }))
  assert.equal(found['edit-step'].enabled, true)
  const none = byId(rowMenu({ ...base, kind: 'done', sequence: 9, feature: 'none' }))
  assert.equal(none['edit-step'].enabled, false)
  assert.match(none['edit-step'].why, /not a feature/)
  assert.equal(found['undo-to'].enabled, false)
  assert.match(found['undo-to'].why, /one step at a time/)
})

test('a refused row: retry at the limit the refusal itself names, why, dismiss', () => {
  const reason = 'Requested radius 6 mm exceeds the local curvature limit at edge 23 (r_max = 4.2 mm).'
  assert.equal(retryValue(reason, 'R6'), 'R4.2')
  assert.equal(retryValue('retry with radius ≤ 4.2mm (r_max), or pass edge_ids', 'R6'), 'R4.2')
  assert.equal(retryValue('Edge 14 is shorter than the chamfer.', 'C1'), null, 'no labelled limit: no number is invented')
  const m = byId(rowMenu({ ...base, value: 'R6', kind: 'refused', retry: 'R4.2', hasDetail: true }))
  assert.equal(m.retry.label, 'Retry at R4.2')
  assert.equal(m['open-detail'].label, 'Why was it refused')
  assert.equal(m.dismiss.enabled, true)
  const plain = byId(rowMenu({ ...base, kind: 'refused', retry: null, hasDetail: false }))
  assert.equal(plain.retry.label, 'Ask to retry')
})

test('a planned row: do next, skip, move, remove -- greyed where they would change nothing', () => {
  const mid = byId(rowMenu({ title: 'Fillet 4 corners', value: 'R5', hasDetail: false, kind: 'planned', plan: { index: 3, length: 6, firstOpen: 3 } }))
  assert.equal(mid['plan-next'].enabled, false, 'already the next step')
  assert.equal(mid['plan-skip'].enabled, true)
  assert.equal(mid['plan-up'].shortcut, 'Alt+↑')
  assert.equal(mid['plan-down'].shortcut, 'Alt+↓')
  assert.equal(mid['plan-remove'].shortcut, 'Del')
  assert.equal(mid['plan-remove'].danger, true)
  const top = byId(rowMenu({ title: 'Box', hasDetail: false, kind: 'planned', plan: { index: 0, length: 1, firstOpen: 0 } }))
  assert.equal(top['plan-up'].enabled, false)
  assert.equal(top['plan-down'].enabled, false)
  assert.equal(top['plan-remove'].enabled, false)
  assert.match(top['plan-remove'].why, /at least one step/)
  const skipped = byId(rowMenu({ title: 'Box', hasDetail: false, kind: 'skipped', plan: { index: 2, length: 4, firstOpen: 1 } }))
  assert.equal(skipped['plan-unskip'].label, 'Put back in the plan')
})

test('an ongoing row stops the turn; nothing to stop greys it', () => {
  assert.equal(byId(rowMenu({ ...base, kind: 'ongoing', canStop: true })).stop.enabled, true)
  const idle = byId(rowMenu({ ...base, kind: 'ongoing', canStop: false })).stop
  assert.equal(idle.enabled, false)
  assert.ok(idle.why)
  assert.equal(idle.shortcut, undefined, 'Esc closes the menu; Stop has no key')
})

test('a question answers from the menu with its own options, numbered by their bound keys', () => {
  const m = rowMenu({ title: 'Which clearance class?', hasDetail: false, kind: 'question', options: ['Close (H12) - 9.0 mm', 'Medium (H13) - 10.0 mm', 'Free (H14) - 10.5 mm'] })
  assert.deepEqual(m.items.filter((i) => i.id.startsWith('answer:')).map((i) => [i.label, i.shortcut]), [
    ['Close (H12) - 9.0 mm', '1'],
    ['Medium (H13) - 10.0 mm', '2'],
    ['Free (H14) - 10.5 mm', '3'],
  ])
  assert.ok(byId(m)['ask-back'].enabled)
  const answered = rowMenu({ title: 'Which?', hasDetail: false, kind: 'question', options: ['A', 'B'], answered: true })
  assert.ok(answered.items.filter((i) => i.id.startsWith('answer:')).every((i) => !i.enabled && i.why))
})

test('a certified check opens its table; the certificate id is greyed until the server gives one', () => {
  const m = byId(rowMenu({ title: 'Check', value: '144 853 mm³', hasDetail: true, kind: 'cert' }))
  assert.equal(m['open-check'].enabled, true)
  assert.equal(m['copy-cert'].enabled, false)
  assert.match(m['copy-cert'].why, /certificate id/)
  assert.equal(m['copy-cert'].shortcut, undefined, 'a greyed item shows no key')
})

test('a check whose certificate carries its id (round R): copy it', () => {
  const id = 'sha256:' + 'ab'.repeat(32)
  const m = byId(rowMenu({ title: 'Check', value: '144 853 mm³', hasDetail: true, kind: 'cert', certificateId: id }))
  assert.equal(m['copy-cert'].enabled, true)
  assert.equal(m['copy-cert'].why, undefined)
  const blank = byId(rowMenu({ title: 'Check', hasDetail: true, kind: 'cert', certificateId: '' }))
  assert.equal(blank['copy-cert'].enabled, false, 'an empty id is no id')
})

test('the production check row hands its certificate id to the menu and copies it (round R)', async () => {
  // The disconnection gate: the menu rule above is only half; the card must
  // pass the id in and run the copy. Read from the component's source, as
  // card-plain-text.test.mjs reads CardRenderer.tsx.
  const { readFileSync } = await import('node:fs')
  const src = readFileSync(new URL('../src/components/panels/cards/SoundnessCard.tsx', import.meta.url), 'utf8')
  assert.match(src, /rowMenu\(\{ kind: 'cert',.*, certificateId \}\)/, 'the cert row passes certificateId to rowMenu')
  assert.match(src, /id === 'copy-cert' && certificateId\) actions\?\.copyText\?\.\(certificateId\)/, 'copy-cert copies the id')
  assert.match(src, /certificate_id/, 'the id is read from the card')
})

test('failed, have-a-look, replaced and undone rows each get their own first item', () => {
  assert.equal(rowMenu({ ...base, kind: 'failed', hasDetail: true }).items[0].label, 'Why it failed')
  assert.equal(rowMenu({ ...base, kind: 'unsure', hasDetail: true }).items[0].label, 'What to look at')
  assert.equal(rowMenu({ ...base, kind: 'replaced', hasDetail: true }).items[0].label, 'Go to the row that replaced it')
  assert.equal(rowMenu({ ...base, kind: 'undone', hasDetail: false }).items[0].id, 'show-step')
})

test('keys act only where they are shown, and only on an enabled item', () => {
  const key = (k, mods = {}) => ({ key: k, altKey: false, ctrlKey: false, metaKey: false, ...mods })
  const plan = rowMenu({ title: 'Fillet 4 corners', value: 'R5', hasDetail: false, kind: 'planned', plan: { index: 3, length: 6, firstOpen: 2 } })
  assert.equal(menuKey(plan.items, key('ArrowUp', { altKey: true })), 'plan-up')
  assert.equal(menuKey(plan.items, key('ArrowDown', { altKey: true })), 'plan-down')
  assert.equal(menuKey(plan.items, key('Delete')), 'plan-remove')
  assert.equal(menuKey(plan.items, key('ArrowUp')), null, 'a plain arrow moves the focus, it is not Move up')
  const top = rowMenu({ title: 'Box', hasDetail: false, kind: 'planned', plan: { index: 0, length: 2, firstOpen: 0 } })
  assert.equal(menuKey(top.items, key('ArrowUp', { altKey: true })), null, 'greyed: the key does nothing')
  const done = rowMenu({ ...base, kind: 'done' })
  assert.equal(menuKey(done.items, key('c', { ctrlKey: true })), 'copy-value')
  assert.equal(menuKey(done.items, key('c')), null)
  const q = rowMenu({ title: 'Which?', hasDetail: false, kind: 'question', options: ['A', 'B'] })
  assert.equal(menuKey(q.items, key('2')), 'answer:1')
  assert.equal(menuKey(q.items, key('3')), null)
  // Every shortcut shown is one menuKey answers.
  for (const m of [plan, done, q]) {
    for (const i of m.items.filter((x) => x.shortcut && x.enabled)) {
      const [mod, k] = i.shortcut.includes('+') ? i.shortcut.split('+') : [null, i.shortcut]
      const ev = key({ '↑': 'ArrowUp', '↓': 'ArrowDown', Del: 'Delete', C: 'c' }[k] ?? k, { altKey: mod === 'Alt', ctrlKey: mod === 'Ctrl' })
      assert.equal(menuKey(m.items, ev), i.id, i.shortcut)
    }
  }
})

test('ask why puts a plain question in the box', () => {
  assert.equal(askWhyText('Fillet 4 corners', 'R5'), 'Why R5 for "Fillet 4 corners"?')
  assert.equal(askWhyText('Mirror about YZ', undefined), 'Why "Mirror about YZ"?')
})

test('a greyed item never runs from its key, even if one were drawn on it', () => {
  const items = [{ id: 'plan-remove', label: 'Remove from plan', enabled: false, shortcut: 'Del', why: 'A plan keeps at least one step.' }]
  assert.equal(menuKey(items, { key: 'Delete', altKey: false, ctrlKey: false, metaKey: false }), null)
})

test('"Ask why" fills the message box without losing a draft', async () => {
  const { withComposerText } = await import('../src/lib/blackboard-composer.ts')
  assert.equal(withComposerText('', 'Why R5?'), 'Why R5?')
  assert.equal(withComposerText('   ', 'Why R5?'), 'Why R5?')
  assert.equal(withComposerText('Make it steel. ', 'Why R5?'), 'Make it steel. Why R5?')
})
