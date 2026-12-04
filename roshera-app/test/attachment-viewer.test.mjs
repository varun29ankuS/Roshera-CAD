// Run: node --experimental-strip-types --test test/attachment-viewer.test.mjs
//
// Click an attachment chip and see exactly what the agent was sent
// (components/panels/AttachmentViewer.tsx). "i cannot click the input
// file.png and see what was send ? from a pop up" (Varun, 2026-12-04).
//
// - What the viewer lists for an attachment is what `buildPrompt` sent: the
//   same opening block, the same labels, the same order, the same bytes --
//   read back from the very blocks, never from a second plan.
// - The sent images are kept in this browser (lib/sent-attachments.ts),
//   bounded by count and by bytes, oldest out first; where they are gone the
//   viewer says so and lists the labels from the line's record.
// - The notebook's text still carries no image data.
// - Both chip kinds open the viewer.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { randomBytes } from 'node:crypto'
import {
  IMAGES_PER_PDF_PAGE,
  base64DecodedBytes,
  buildPrompt,
  goneView,
  pagePlan,
  pageParts,
  parseSentAttachment,
  pdfImageLabel,
  recordImageLabels,
  recordOf,
  sentAttachmentOf,
  sentAttachments,
  sentImageUrl,
  splitAttachments,
  withAttachmentRecord,
} from '../src/lib/prompt-attachments.ts'
import { createSentAttachmentStore, planEviction, sentBytes } from '../src/lib/sent-attachments.ts'

const src = (rel) => readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'src', rel), 'utf8')

const b64 = (n) => randomBytes(n).toString('base64')

/** A PDF of `pages` pages, prepared as attachment-prepare.ts does: every
 *  page's rectangles from `pagePlan`, each labelled by `pdfImageLabel`. */
function pdf(name, pages) {
  const images = []
  for (let page = 1; page <= pages; page++) {
    const plan = pagePlan(1190.55, 841.89)
    for (const r of [plan.full, ...plan.tiles]) {
      images.push({ label: pdfImageLabel(name, page, pages, r.label), mimeType: 'image/png', data: b64(300 + page) })
    }
  }
  return { name, kind: 'pdf', pages, images, thumb: null }
}

const photo = (name = 'input.png') => ({
  name,
  kind: 'image',
  images: [{ label: name, mimeType: 'image/jpeg', data: b64(512) }],
  thumb: null,
})

/** The viewer's list, laid back out as blocks. */
function asBlocks(sent) {
  return sent.flatMap((s) => [
    { type: 'text', text: s.intro },
    ...s.images.flatMap((i) => [
      { type: 'text', text: i.label },
      { type: 'image', data: i.data, mimeType: i.mimeType },
    ]),
  ])
}

// ── What the viewer lists is what was sent ─────────────────────────────

test('the viewer lists, for every attachment, exactly the blocks buildPrompt sent: opening block, labels, order, bytes', () => {
  const atts = [pdf('drawing.pdf', 3), photo('input.png'), pdf('detail.pdf', 1)]
  for (const words of ['Build this part.', '', '  \n']) {
    const sent = buildPrompt(words, atts)
    const afterWords = words.trim() === '' ? sent : sent.slice(1)
    assert.deepEqual(asBlocks(sentAttachments(atts)), afterWords)
  }
  // The same base64 strings, not copies re-encoded: the image is the bytes sent.
  const view = sentAttachments(atts)
  assert.equal(view[0].images.length, 3 * IMAGES_PER_PDF_PAGE)
  assert.equal(view[0].images[6].label, 'drawing.pdf, page 2 of 3, top-left quarter')
  assert.equal(view[0].images[6].data, atts[0].images[6].data)
  assert.equal(sentImageUrl(view[1].images[0]), `data:image/jpeg;base64,${atts[1].images[0].data}`)
  assert.match(view[1].intro, /^Attachment 2 of 3: input\.png -- an image\./)
})

test('a composer chip shows the attachment numbered as the message will number it', () => {
  const atts = [photo('a.png'), pdf('b.pdf', 1)]
  const sent = buildPrompt('x', atts)
  const one = sentAttachmentOf(atts[1], 1, 2)
  assert.equal(one.intro, sent[1 + 3].text, 'the second attachment’s opening block, verbatim')
  assert.match(one.intro, /^Attachment 2 of 2: b\.pdf/)
  assert.deepEqual(asBlocks([one]), sent.slice(4))
})

test('the byte size shown is the size of the file the base64 decodes to', () => {
  for (const n of [0, 1, 2, 3, 4, 5, 1000, 12345]) {
    const data = b64(n)
    assert.equal(base64DecodedBytes(data), Buffer.from(data, 'base64').length, `${n} bytes`)
  }
})

// ── The labels named again from the record ─────────────────────────────

test('a record names every label the agent read, without the images', () => {
  const d = pdf('drawing.pdf', 2)
  assert.deepEqual(recordImageLabels(recordOf(d)), d.images.map((i) => i.label))
  const p = photo('input.png')
  assert.deepEqual(recordImageLabels(recordOf(p)), ['input.png'])
  assert.deepEqual(pageParts(), [
    'whole page',
    'top-left quarter',
    'top-right quarter',
    'bottom-left quarter',
    'bottom-right quarter',
  ])
  // A count the plan does not make: the count only, never a guessed list.
  assert.equal(recordImageLabels({ name: 'odd.pdf', kind: 'pdf', pages: 2, images: 7 }), null)
  assert.equal(recordImageLabels({ name: 'odd.pdf', kind: 'pdf', images: 5 }), null)
})

test('the gone state says so plainly, with the count and the labels', () => {
  const g = goneView(recordOf(pdf('drawing.pdf', 3)))
  assert.match(g.message, /^The full images of this message are no longer stored in this browser\. The agent was sent 15 images for drawing\.pdf:$/)
  assert.equal(g.images, 15)
  assert.equal(g.labels.length, 15)
  assert.equal(g.labels[14], 'drawing.pdf, page 3 of 3, bottom-right quarter')
  const odd = goneView({ name: 'odd.pdf', kind: 'pdf', pages: 2, images: 7 })
  assert.equal(odd.labels, null)
  assert.match(odd.message, /sent 7 images for odd\.pdf\.$/)
})

// ── The store ──────────────────────────────────────────────────────────

/** IndexedDB's shape, in memory: metas listed apart from the images. */
function memoryBackend() {
  const messages = new Map()
  const attachments = new Map()
  const b = {
    fail: false,
    messages,
    attachments,
    async listMessages() {
      if (b.fail) throw new Error('blocked')
      return [...messages.values()].map((m) => ({ ...m }))
    },
    async getAttachment(lineId, index) {
      if (b.fail) throw new Error('blocked')
      const row = attachments.get(`${lineId}#${index}`)
      return row === undefined ? undefined : structuredClone(row)
    },
    async putMessage(meta, atts, evict) {
      if (b.fail) throw new Error('blocked')
      for (const old of evict) {
        messages.delete(old.lineId)
        for (let i = 0; i < old.count; i++) attachments.delete(`${old.lineId}#${i}`)
      }
      atts.forEach((a, i) => attachments.set(`${meta.lineId}#${i}`, structuredClone(a)))
      messages.set(meta.lineId, { ...meta })
    },
  }
  return b
}

function storeWith(backend, caps) {
  return createSentAttachmentStore({ backend: async () => backend, caps })
}

const message = (...atts) => sentAttachments(atts)

test('store: what a line sent is read back, in this session and after a reload', async () => {
  const backend = memoryBackend()
  const store = storeWith(backend)
  const sent = message(pdf('drawing.pdf', 1), photo('input.png'))
  await store.remember('bb-1', sent)

  const now = await store.lookup('bb-1', 1, { name: 'input.png', kind: 'image', images: 1 })
  assert.equal(now.state, 'stored')
  assert.deepEqual(now.attachment, sent[1])

  store.forgetMemory() // the page reloaded
  const later = await store.lookup('bb-1', 0, recordOf(pdf('drawing.pdf', 1)))
  assert.equal(later.state, 'stored')
  assert.deepEqual(later.attachment, sent[0])
})

test('store: over the message cap, the oldest message goes first', async () => {
  const backend = memoryBackend()
  const store = storeWith(backend, { messages: 3, bytes: 1e9 })
  for (const id of ['bb-1', 'bb-2', 'bb-3', 'bb-4']) await store.remember(id, message(photo(`${id}.png`)))
  assert.deepEqual([...backend.messages.keys()].sort(), ['bb-2', 'bb-3', 'bb-4'])
  assert.equal(backend.attachments.has('bb-1#0'), false, 'its images went with it')
  store.forgetMemory()
  const gone = await store.lookup('bb-1', 0, { name: 'bb-1.png', kind: 'image', images: 1 })
  assert.equal(gone.state, 'gone')
  assert.equal((await store.lookup('bb-4', 0, { name: 'bb-4.png', kind: 'image', images: 1 })).state, 'stored')
})

test('store: over the byte cap, the oldest messages go first until it fits', async () => {
  const backend = memoryBackend()
  const one = message(photo('a.png'))
  const size = sentBytes(one)
  // Room for two messages of this size, not three.
  const store = storeWith(backend, { messages: 100, bytes: size * 2 + 10 })
  await store.remember('bb-1', message(photo('a.png')))
  await store.remember('bb-2', message(photo('a.png')))
  await store.remember('bb-3', message(photo('a.png')))
  assert.deepEqual([...backend.messages.keys()].sort(), ['bb-2', 'bb-3'])

  // The session's memory is bounded the same way (no storage behind it).
  const memoryOnly = createSentAttachmentStore({ backend: async () => null, caps: { messages: 100, bytes: size * 2 + 10 } })
  for (const id of ['bb-1', 'bb-2', 'bb-3']) await memoryOnly.remember(id, message(photo('a.png')))
  const rec = { name: 'a.png', kind: 'image', images: 1 }
  assert.deepEqual(
    await Promise.all(['bb-1', 'bb-2', 'bb-3'].map(async (id) => (await memoryOnly.lookup(id, 0, rec)).state)),
    ['gone', 'stored', 'stored'],
  )
})

test('store: two sends in quick succession still leave the store within its caps', async () => {
  const backend = memoryBackend()
  const store = storeWith(backend, { messages: 1, bytes: 1e9 })
  // Not awaited one by one: the second write starts while the first runs.
  await Promise.all([store.remember('bb-1', message(photo('a.png'))), store.remember('bb-2', message(photo('b.png')))])
  assert.deepEqual([...backend.messages.keys()], ['bb-2'])
  assert.deepEqual([...backend.attachments.keys()], ['bb-2#0'])
})

test('eviction plan: oldest first by seq, the newcomer always kept, a too-big newcomer not stored', () => {
  const metas = [
    { lineId: 'c', seq: 3, bytes: 10, count: 1 },
    { lineId: 'a', seq: 1, bytes: 10, count: 1 },
    { lineId: 'b', seq: 2, bytes: 10, count: 1 },
  ]
  const plan = planEviction(metas, { lineId: 'd', seq: 4, bytes: 15, count: 1 }, { messages: 10, bytes: 30 })
  assert.deepEqual(plan.evict.map((m) => m.lineId), ['a', 'b'])
  assert.equal(plan.keep, true)
  assert.deepEqual(planEviction(metas, { lineId: 'd', seq: 4, bytes: 31, count: 1 }, { messages: 10, bytes: 30 }), {
    keep: false,
    evict: [],
  })
  // The same line stored again replaces itself.
  assert.deepEqual(
    planEviction(metas, { lineId: 'b', seq: 5, bytes: 1, count: 1 }, { messages: 10, bytes: 100 }).evict.map((m) => m.lineId),
    ['b'],
  )
})

test('store: a missing entry is the gone state, with the labels from the record', async () => {
  const store = storeWith(memoryBackend())
  const record = recordOf(pdf('drawing.pdf', 2))
  const r = await store.lookup('bb-never-stored', 0, record)
  assert.equal(r.state, 'gone')
  assert.deepEqual(r.gone, goneView(record))
  assert.equal(r.gone.labels.length, 10)
})

test('store: blocked storage keeps the session’s copy, and after a reload says gone -- never throws', async () => {
  const backend = memoryBackend()
  backend.fail = true
  const store = storeWith(backend)
  const sent = message(photo('input.png'))
  await store.remember('bb-1', sent)
  const rec = { name: 'input.png', kind: 'image', images: 1 }
  assert.equal((await store.lookup('bb-1', 0, rec)).state, 'stored')
  store.forgetMemory()
  assert.equal((await store.lookup('bb-1', 0, rec)).state, 'gone')
  // No IndexedDB at all (another browser, node): the same.
  const none = createSentAttachmentStore({ backend: async () => null })
  assert.equal((await none.lookup('bb-1', 0, rec)).state, 'gone')
})

test('store: a stored entry that is not this record’s file, or is malformed, is never shown', async () => {
  const backend = memoryBackend()
  const store = storeWith(backend)
  await store.remember('bb-1', message(photo('input.png')))
  store.forgetMemory()
  assert.equal((await store.lookup('bb-1', 0, { name: 'other.png', kind: 'image', images: 1 })).state, 'gone')
  backend.attachments.set('bb-1#0', { name: 'input.png', kind: 'image', intro: 'x', images: [{ label: 'input.png', mimeType: 'image/png', data: '"><script>' }] })
  assert.equal((await store.lookup('bb-1', 0, { name: 'input.png', kind: 'image', images: 1 })).state, 'gone')
  assert.equal(parseSentAttachment({ name: 'a', kind: 'image', intro: '', images: [{ label: 'a', mimeType: 'text/html', data: 'AAAA' }] }), null)
  const ok = message(pdf('d.pdf', 1))[0]
  assert.deepEqual(parseSentAttachment(structuredClone(ok)), ok)
})

// ── The notebook record holds no image data ────────────────────────────

test('the sent line’s text holds names and counts, never the images', () => {
  const atts = [pdf('drawing.pdf', 2), photo('input.png')]
  const line = withAttachmentRecord('Build this.', atts.map(recordOf))
  for (const a of atts) for (const i of a.images) assert.ok(!line.includes(i.data), `no image data for ${i.label}`)
  assert.ok(line.length < 400, `${line.length} chars`)
  assert.deepEqual(splitAttachments(line).records, atts.map(recordOf))

  // The send path: the record goes into the line, the images into the
  // browser-side store, keyed by that line's id.
  const ai = src('lib/ai-client.ts')
  assert.match(ai, /addLine\(withAttachmentRecord\(text, attachments\.map\(recordOf\)\), 'user'\)/)
  assert.match(ai, /sentAttachmentStore\.remember\(lineId, sentAttachments\(attachments\)\)/)
  assert.doesNotMatch(ai, /addLine\([^)]*sentAttachments/)
})

// ── Both chips open the viewer ─────────────────────────────────────────

test('both chip kinds are buttons that open the viewer, named for what they show', () => {
  const chips = src('components/panels/AttachmentChips.tsx')
  const composer = chips.slice(chips.indexOf('export function ComposerAttachmentChips'), chips.indexOf('function useLineThumbs'))
  const line = chips.slice(chips.indexOf('export function LineAttachmentChips'))
  assert.match(chips, /`Show what was sent: \$\{name\}`/)

  assert.match(composer, /<AttachmentViewer source=\{source\}/)
  assert.match(composer, /<button[^>]*?\s+onClick=\{\(e\) => \{\s*trigger\.current = e\.currentTarget\s*setOpen\(\{ id: a\.id, opening: \+\+openings \}\)/)
  assert.match(composer, /aria-label=\{showLabel\(a\.name, false\)\}/)
  assert.match(composer, /attachment: sentAttachmentOf\(openPrepared, openAt, ready\.length\)/, 'built from the same blocks the message sends')

  assert.match(line, /<AttachmentViewer source=\{source\}/)
  assert.match(line, /<button[^>]*?\s+onClick=\{\(e\) => \{\s*trigger\.current = e\.currentTarget\s*setOpen\(\{ at: i, opening: \+\+openings \}\)/)
  assert.match(line, /aria-label=\{showLabel\(r\.name, true\)\}/)

  const viewer = src('components/panels/AttachmentViewer.tsx')
  assert.match(viewer, /finalFocus=\{returnFocus\}/, 'focus returns to the chip')
  for (const key of ['Escape', 'ArrowLeft', 'ArrowRight']) assert.match(viewer, new RegExp(`e\\.key === '${key}'`))
  assert.match(viewer, /e\.stopPropagation\(\)/, 'keys never reach the scene shortcuts behind it')
  assert.match(viewer, /sentAttachmentStore\.lookup\(/)
  assert.doesNotMatch(viewer, /backdrop-blur|blur-/, 'no blur')
})
