// Run: node --experimental-strip-types --test test/prompt-attachments.test.mjs
//
// Images and PDF drawings attached to a message for the agent
// (lib/prompt-attachments.ts): how a PDF page is cut into the whole page and
// four quarters, how big an image is sent, which bytes are which file, the
// content blocks the agent receives, the limits refused before anything is
// sent, what the notebook keeps of a sent line, and how a turn the model
// could not take reads. Against the source itself: the composer mounts the
// chips, the send path carries the blocks, both retries resend them.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  ACP_POST_LIMIT_BYTES,
  ATTACHMENTS_FENCE,
  IMAGES_PER_PDF_PAGE,
  LONG_EDGE_PX,
  MAX_IMAGES_PER_MESSAGE,
  MAX_IMAGE_BASE64_BYTES,
  MAX_PROMPT_BYTES,
  THUMB_EDGE_PX,
  attachmentName,
  attachmentTurnFailure,
  buildPrompt,
  checkPromptLimits,
  encodeMimeFor,
  fitLongEdge,
  formatBytes,
  pagePlan,
  pdfTooManyImages,
  promptBytes,
  recordOf,
  sniffFileKind,
  splitAttachments,
  withAttachmentRecord,
} from '../src/lib/prompt-attachments.ts'
import { messageText, splitSelection } from '../src/lib/selection-attachment.ts'
import { classifyBlackboardContent } from '../src/lib/blackboard-content.ts'
import { cardsInText, lineVerdict } from '../src/lib/blackboard-line-state.ts'
import { evidenceByLastLine, turnEvidence } from '../src/lib/turn-evidence.ts'

const src = (rel) => readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'src', rel), 'utf8')

const utf8 = (s) => Buffer.byteLength(s, 'utf8')

// ── The tile plan for a page ────────────────────────────────────────────

/** Union of the tiles' rectangles covers [0,w]x[0,h]: every point of a
 *  fine grid lies inside at least one tile. */
function covers(tiles, w, h) {
  const steps = 97
  for (let i = 0; i <= steps; i++) {
    for (let j = 0; j <= steps; j++) {
      const x = (w * i) / steps
      const y = (h * j) / steps
      const inside = tiles.some((t) => x >= t.x - 1e-9 && x <= t.x + t.w + 1e-9 && y >= t.y - 1e-9 && y <= t.y + t.h + 1e-9)
      if (!inside) return { x, y }
    }
  }
  return null
}

for (const [name, w, h] of [
  ['portrait (US letter, 612 x 792 pt)', 612, 792],
  ['landscape (ISO A3, 1190.55 x 841.89 pt)', 1190.55, 841.89],
]) {
  test(`tile plan, ${name}: the whole page then four quarters, each long edge exactly ${LONG_EDGE_PX} px`, () => {
    const plan = pagePlan(w, h)
    assert.equal(plan.full.label, 'whole page')
    assert.equal(plan.full.x, 0)
    assert.equal(plan.full.y, 0)
    assert.equal(plan.full.w, w)
    assert.equal(plan.full.h, h)
    assert.ok(Math.abs(plan.full.scale - LONG_EDGE_PX / Math.max(w, h)) < 1e-12)
    assert.equal(Math.max(plan.full.width, plan.full.height), LONG_EDGE_PX)

    assert.deepEqual(
      plan.tiles.map((t) => t.label),
      ['top-left quarter', 'top-right quarter', 'bottom-left quarter', 'bottom-right quarter'],
    )
    for (const t of plan.tiles) {
      // Rendered fresh at the scale that makes ITS long edge 1568 px.
      assert.ok(Math.abs(t.scale - LONG_EDGE_PX / Math.max(t.w, t.h)) < 1e-12, `${t.label} scale`)
      assert.ok(Math.max(t.width, t.height) <= LONG_EDGE_PX, `${t.label} long edge ${Math.max(t.width, t.height)}`)
      assert.equal(Math.max(t.width, t.height), LONG_EDGE_PX, `${t.label} uses the full budget`)
      // Pixel size is the crop at that scale, aspect kept.
      assert.equal(t.width, Math.round(t.w * t.scale))
      assert.equal(t.height, Math.round(t.h * t.scale))
      // Inside the page.
      assert.ok(t.x >= 0 && t.y >= 0 && t.x + t.w <= w + 1e-9 && t.y + t.h <= h + 1e-9, `${t.label} inside the page`)
      // A quarter is sharper than the whole page: that is why it is sent.
      assert.ok(t.scale > plan.full.scale * 1.6, `${t.label} renders finer than the whole page`)
    }
  })

  test(`tile plan, ${name}: the four quarters cover the page, overlapping 8 % like render_pages.py`, () => {
    const plan = pagePlan(w, h)
    assert.equal(covers(plan.tiles, w, h), null)
    const [tl, tr, bl, br] = plan.tiles
    // Corners anchored at the page corners.
    assert.equal(tl.x, 0)
    assert.equal(tl.y, 0)
    assert.ok(Math.abs(tr.x + tr.w - w) < 1e-9)
    assert.ok(Math.abs(br.y + br.h - h) < 1e-9)
    assert.equal(bl.x, 0)
    // Each quarter reaches 8 % of a cell past the centre line.
    const padW = (w / 2) * 0.08
    const padH = (h / 2) * 0.08
    assert.ok(Math.abs(tl.w - (w / 2 + padW)) < 1e-9)
    assert.ok(Math.abs(tl.h - (h / 2 + padH)) < 1e-9)
    assert.ok(Math.abs(tr.x - (w / 2 - padW)) < 1e-9)
    assert.ok(Math.abs(bl.y - (h / 2 - padH)) < 1e-9)
  })
}

test('a PDF page is sent as 5 images: the whole page and its 4 quarters', () => {
  assert.equal(IMAGES_PER_PDF_PAGE, 5)
  assert.equal(pagePlan(612, 792).tiles.length + 1, IMAGES_PER_PDF_PAGE)
})

test('a degenerate page size is refused, never planned', () => {
  assert.throws(() => pagePlan(0, 792))
  assert.throws(() => pagePlan(612, Number.NaN))
})

// ── The downscale size for an image ─────────────────────────────────────

test('downscale: the long edge is capped at 1568 px, aspect kept', () => {
  assert.deepEqual(fitLongEdge(4032, 3024), { width: 1568, height: 1176, scaled: true })
  assert.deepEqual(fitLongEdge(3024, 4032), { width: 1176, height: 1568, scaled: true })
  assert.deepEqual(fitLongEdge(1569, 10), { width: 1568, height: 10, scaled: true })
  // A sliver never collapses to zero pixels.
  assert.deepEqual(fitLongEdge(20000, 3), { width: 1568, height: 1, scaled: true })
})

test('downscale: an image already within 1568 px is untouched', () => {
  assert.deepEqual(fitLongEdge(1568, 900), { width: 1568, height: 900, scaled: false })
  assert.deepEqual(fitLongEdge(640, 480), { width: 640, height: 480, scaled: false })
})

test('the stored thumbnail is at most 160 px', () => {
  assert.equal(THUMB_EDGE_PX, 160)
  assert.deepEqual(fitLongEdge(1568, 1176, THUMB_EDGE_PX), { width: 160, height: 120, scaled: true })
})

test('encoding: PNG kept for line art and screenshots, JPEG only when it was JPEG', () => {
  assert.equal(encodeMimeFor('image/png', true), 'image/png')
  assert.equal(encodeMimeFor('image/jpeg', true), 'image/jpeg')
  assert.equal(encodeMimeFor('image/webp', true), 'image/png')
  assert.equal(encodeMimeFor('image/gif', true), 'image/png')
  // Not scaled: the original bytes go, as what they are.
  assert.equal(encodeMimeFor('image/webp', false), 'image/webp')
  assert.equal(encodeMimeFor('image/gif', false), 'image/gif')
})

test('file kind is read from the bytes, never from the name or the browser', () => {
  const b = (...xs) => Uint8Array.from(xs)
  assert.equal(sniffFileKind(b(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0)), 'image/png')
  assert.equal(sniffFileKind(b(0xff, 0xd8, 0xff, 0xe0, 0, 0)), 'image/jpeg')
  assert.equal(sniffFileKind(new TextEncoder().encode('GIF89a......')), 'image/gif')
  assert.equal(sniffFileKind(new TextEncoder().encode('RIFF\x00\x00\x00\x00WEBPVP8 ')), 'image/webp')
  assert.equal(sniffFileKind(new TextEncoder().encode('%PDF-1.7\n')), 'application/pdf')
  assert.equal(sniffFileKind(new TextEncoder().encode('RIFF\x00\x00\x00\x00WAVEfmt ')), null)
  assert.equal(sniffFileKind(new TextEncoder().encode('PK\x03\x04 a docx')), null)
  assert.equal(sniffFileKind(b()), null)
})

test('every attachment in a message has its own name, so each label points at one file', () => {
  assert.equal(attachmentName('drawing.pdf', new Set()), 'drawing.pdf')
  assert.equal(attachmentName('image.png', new Set(['image.png'])), 'image (2).png')
  assert.equal(attachmentName('image.png', new Set(['image.png', 'image (2).png'])), 'image (3).png')
  assert.equal(attachmentName('', new Set()), 'pasted image.png')
  assert.equal(attachmentName('README', new Set(['README'])), 'README (2)')
})

// ── The prompt builder ──────────────────────────────────────────────────

const img = (label, data = 'AAAA', mimeType = 'image/png') => ({ label, mimeType, data })
const photo = { name: 'bracket photo.jpg', kind: 'image', images: [img('bracket photo.jpg', 'JJJJ', 'image/jpeg')], thumb: null }
const drawing = {
  name: 'drawing.pdf',
  kind: 'pdf',
  pages: 2,
  images: [
    img('drawing.pdf, page 1 of 2, whole page', 'P1F'),
    img('drawing.pdf, page 1 of 2, top-left quarter', 'P1A'),
    img('drawing.pdf, page 1 of 2, top-right quarter', 'P1B'),
    img('drawing.pdf, page 1 of 2, bottom-left quarter', 'P1C'),
    img('drawing.pdf, page 1 of 2, bottom-right quarter', 'P1D'),
    img('drawing.pdf, page 2 of 2, whole page', 'P2F'),
  ],
  thumb: null,
}

test('prompt: the text block first, then each attachment in order, a label before every image', () => {
  const blocks = buildPrompt('Build this part.', [drawing, photo])
  assert.deepEqual(blocks[0], { type: 'text', text: 'Build this part.' })

  // Every image block is preceded by its own label.
  for (let i = 0; i < blocks.length; i++) {
    if (blocks[i].type !== 'image') continue
    assert.equal(blocks[i - 1].type, 'text', `image ${i} has a label before it`)
  }
  const images = blocks.filter((b) => b.type === 'image')
  assert.deepEqual(
    images.map((b) => b.data),
    ['P1F', 'P1A', 'P1B', 'P1C', 'P1D', 'P2F', 'JJJJ'],
    'attachment order kept, pages and quarters in reading order',
  )
  const labelOf = (data) => blocks[blocks.findIndex((b) => b.data === data) - 1].text
  assert.equal(labelOf('P1B'), 'drawing.pdf, page 1 of 2, top-right quarter')
  assert.equal(labelOf('P2F'), 'drawing.pdf, page 2 of 2, whole page')
  assert.equal(labelOf('JJJJ'), 'bracket photo.jpg')

  // Each attachment opens with one text block naming it, before its images.
  const intro1 = blocks[1]
  assert.equal(intro1.type, 'text')
  assert.match(intro1.text, /drawing\.pdf/)
  assert.match(intro1.text, /2 pages/)
  const introPhoto = blocks.findIndex((b) => b.type === 'text' && /bracket photo\.jpg/.test(b.text) && /Attachment 2 of 2/.test(b.text))
  assert.ok(introPhoto > blocks.findIndex((b) => b.data === 'P2F'), 'the second attachment follows the first')
})

test('prompt: mime types are the encoded bytes’ own', () => {
  const blocks = buildPrompt('x', [drawing, photo])
  const images = blocks.filter((b) => b.type === 'image')
  assert.deepEqual(images.map((b) => b.mimeType), ['image/png', 'image/png', 'image/png', 'image/png', 'image/png', 'image/png', 'image/jpeg'])
  for (const b of images) assert.deepEqual(Object.keys(b).sort(), ['data', 'mimeType', 'type'])
})

test('prompt: no words means no empty text block (the API refuses one)', () => {
  const blocks = buildPrompt('', [photo])
  assert.equal(blocks.filter((b) => b.type === 'text' && b.text.trim() === '').length, 0)
  assert.equal(blocks[0].type, 'text')
  assert.match(blocks[0].text, /Attachment 1 of 1/)
  assert.equal(buildPrompt('   \n', [photo])[0].text.includes('Attachment 1 of 1'), true)
})

test('prompt: the agent is told to say so when it cannot see the images', () => {
  const intro = buildPrompt('x', [photo])[1].text
  assert.match(intro, /cannot see/i)
})

test('promptBytes is the exact UTF-8 size of the serialized prompt array', () => {
  for (const [text, atts] of [
    ['Build this part. Ø 12 ± 0.05 — "quoted" \\ back', [drawing, photo]],
    ['', [photo]],
    ['only words', []],
  ]) {
    assert.equal(promptBytes(text, atts), utf8(JSON.stringify(buildPrompt(text, atts))))
  }
})

// ── The limits ──────────────────────────────────────────────────────────

const many = (name, n, data = 'A') => ({
  name,
  kind: 'image',
  images: Array.from({ length: n }, (_, i) => img(`${name} ${i + 1}`, data)),
  thumb: null,
})

test('limits: 100 images in one message passes; 101 is refused, naming the attachment and the overage', () => {
  assert.equal(MAX_IMAGES_PER_MESSAGE, 100)
  assert.equal(checkPromptLimits('go', [many('a.png', 60), many('b.png', 40)]), null)
  const r = checkPromptLimits('go', [many('a.png', 60), many('b.png', 40), many('c.png', 1)])
  assert.ok(r, 'refused')
  assert.equal(r.attachment, 'c.png')
  assert.match(r.message, /c\.png/)
  assert.match(r.message, /101 images/)
  assert.match(r.message, /1 over/)
})

test('limits: a PDF too big on its own says so, by name, before any page is rendered', () => {
  assert.equal(pdfTooManyImages('spec.pdf', 20), null) // 20 x 5 = 100, exactly the limit
  const msg = pdfTooManyImages('spec.pdf', 21)
  assert.match(msg, /spec\.pdf/)
  assert.match(msg, /21 pages/)
  assert.match(msg, /105 images/)
  assert.match(msg, /5 over/)
})

test(`limits: a prompt of exactly the transport's ${MAX_PROMPT_BYTES} bytes passes; one byte more is refused by name`, () => {
  // Under the 16 MiB the /acp transport takes, the JSON-RPC envelope's
  // reserve kept free.
  assert.equal(ACP_POST_LIMIT_BYTES, 16 * 1024 * 1024)
  assert.ok(MAX_PROMPT_BYTES < ACP_POST_LIMIT_BYTES)
  const text = 'Build these.'
  // Spread over several images so none trips the 5 MB per-image limit.
  const share = Math.floor(MAX_PROMPT_BYTES / 4)
  const fillers = [0, 1, 2].map((i) => ({ ...many(`part-${i}.png`, 1, 'A'.repeat(share)) }))
  const base = promptBytes(text, fillers)
  const last = (() => {
    const probe = { name: 'last.png', kind: 'image', images: [img('last.png', '')], thumb: null }
    const without = promptBytes(text, [...fillers, probe])
    return (extra) => ({ ...probe, images: [img('last.png', 'A'.repeat(MAX_PROMPT_BYTES - without + extra))] })
  })()
  assert.ok(base < MAX_PROMPT_BYTES)
  const at = [...fillers, last(0)]
  assert.equal(promptBytes(text, at), MAX_PROMPT_BYTES)
  assert.equal(checkPromptLimits(text, at), null, 'exactly at the limit passes')
  const over = [...fillers, last(1)]
  const r = checkPromptLimits(text, over)
  assert.ok(r, 'one byte over is refused')
  assert.equal(r.attachment, 'last.png')
  assert.match(r.message, /last\.png/)
  assert.match(r.message, /1 byte over/)
})

test('limits: 30 MB of images is refused, naming the attachment that crossed the limit', () => {
  const r = checkPromptLimits('x', [many('a.png', 4, 'A'.repeat(4 * 1024 * 1024)), many('b.png', 4, 'A'.repeat(4 * 1024 * 1024))])
  assert.ok(r)
  assert.equal(r.attachment, 'a.png', 'a.png alone is 16 MiB of base64 plus labels: it crosses first')
  assert.match(r.message, /brings this message to 16\.0 MB/)
  assert.match(r.message, /\d+ KB over/)
})

test('limits: one image over 5 MB of base64 is refused by name, exactly 5 MB passes', () => {
  assert.equal(MAX_IMAGE_BASE64_BYTES, 5 * 1024 * 1024)
  assert.equal(checkPromptLimits('x', [many('ok.png', 1, 'A'.repeat(MAX_IMAGE_BASE64_BYTES))]), null)
  const r = checkPromptLimits('x', [many('huge.png', 1, 'A'.repeat(MAX_IMAGE_BASE64_BYTES + 2048))])
  assert.ok(r)
  assert.equal(r.attachment, 'huge.png')
  assert.match(r.message, /huge\.png/)
  assert.match(r.message, /2 KB over/)
})

test('limits: nothing attached is never refused', () => {
  assert.equal(checkPromptLimits('a plain question', []), null)
})

test('byte sizes read as words', () => {
  assert.equal(formatBytes(1), '1 byte')
  assert.equal(formatBytes(700), '700 bytes')
  assert.equal(formatBytes(2048), '2 KB')
  assert.equal(formatBytes(16 * 1024 * 1024), '16.0 MB')
})

// ── What the notebook keeps ─────────────────────────────────────────────

test('the sent line records names, kinds and page counts -- never an image', () => {
  const big = 'Q'.repeat(300_000)
  const withBig = { ...drawing, images: drawing.images.map((i) => ({ ...i, data: big })), thumb: 'data:image/jpeg;base64,' + 'T'.repeat(5000) }
  const line = withAttachmentRecord('Build this part.', [withBig, photo].map(recordOf))
  assert.ok(!line.includes(big.slice(0, 64)), 'no image data in the saved text')
  assert.ok(!line.includes('base64'), 'no data URL in the saved text')
  assert.ok(line.length < 600, `the record is small (${line.length} chars)`)
  assert.ok(line.startsWith('Build this part.\n\n```' + ATTACHMENTS_FENCE))

  const read = splitAttachments(line)
  assert.equal(read.prose, 'Build this part.')
  assert.deepEqual(read.records, [
    { name: 'drawing.pdf', kind: 'pdf', pages: 2, images: 6 },
    { name: 'bracket photo.jpg', kind: 'image', images: 1 },
  ])
})

test('the record of a text-only line is the text, byte for byte', () => {
  const words = 'Fillet the top edges 2 mm.'
  assert.equal(withAttachmentRecord(words, []), words)
  assert.deepEqual(splitAttachments(words), { prose: words, records: null })
})

test('the record survives a name that tries to close the fence', () => {
  const evil = { name: 'a```\nb.png', kind: 'image', images: [img('x')], thumb: null }
  const line = withAttachmentRecord('hi', [recordOf(evil)])
  assert.equal(splitAttachments(line).records[0].name, 'a```\nb.png')
})

test('a record block mid-text, or malformed, is the person’s text, never a guessed chip', () => {
  const mid = 'before\n\n```' + ATTACHMENTS_FENCE + '\n{"name":"a.png","kind":"image","images":1}\n```\n\nafter'
  assert.deepEqual(splitAttachments(mid), { prose: mid, records: null })
  const bad = 'x\n\n```' + ATTACHMENTS_FENCE + '\n{"name":"a.png","kind":"movie","images":1}\n```'
  assert.deepEqual(splitAttachments(bad), { prose: bad, records: null })
})

test('the record sits after the selection block and both read back', () => {
  const selection = '```roshera:selection\n{"kind":"part","part":"Flange","object_id":"aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa"}\n```'
  const sent = `Drill this.\n\n${selection}`
  const line = withAttachmentRecord(sent, [recordOf(photo)])
  const files = splitAttachments(line)
  assert.equal(files.prose, sent)
  const sel = splitSelection(files.prose)
  assert.equal(sel.prose, 'Drill this.')
  assert.equal(sel.attachment.items[0].part, 'Flange')
  // The one-line places (queue strip, collapsed board) show only the words.
  assert.equal(messageText(line), 'Drill this.')
})

test('the record is not a card: it never colours a line or a turn as evidence', () => {
  const text = withAttachmentRecord('Build this.', [recordOf(drawing)])
  const line = { id: 'u1', text, author: 'user', createdAt: 1, updatedAt: 1 }
  assert.equal(classifyBlackboardContent(line), 'reasoning')
  assert.deepEqual(cardsInText(text), [])
  assert.equal(lineVerdict(text), null)
  const agent = { id: 'a1', text: 'Built it.', author: 'agent', createdAt: 2, updatedAt: 2 }
  const turns = turnEvidence([line, agent])
  assert.equal(turns.length, 1)
  assert.deepEqual(turns[0].marks, [])
  assert.equal(turns[0].verdict, null)
  assert.equal(evidenceByLastLine([line, agent]).size, 0)
})

// ── A turn the model could not take ─────────────────────────────────────

test('a model without vision reads as one, naming the provider and the way out', () => {
  const t = attachmentTurnFailure({ detail: 'model does not support image input', hadImages: true, provider: 'mistral' })
  assert.ok(t)
  assert.match(t, /images/i)
  assert.match(t, /"mistral"/)
  assert.match(t, /model does not support image input/, 'the provider’s words, verbatim')
  assert.match(t, /without the attachments|model that reads images/i)
})

test('an image error about count or size reads as a limit, never as a model that cannot see', () => {
  for (const detail of [
    'messages.0.content.4.image.source.base64: image exceeds 5 MB maximum',
    'Too many images in request (max 100)',
  ]) {
    const t = attachmentTurnFailure({ detail, hadImages: true, provider: 'anthropic' })
    assert.ok(t, detail)
    assert.match(t, /over a limit/)
    assert.ok(t.includes(detail), 'the provider’s words, verbatim')
    assert.match(t, /earlier in this conversation/)
    assert.doesNotMatch(t, /model that reads images/)
  }
  // And a vision refusal is not mistaken for a limit.
  assert.doesNotMatch(attachmentTurnFailure({ detail: 'model does not support image input', hadImages: true, provider: 'x' }), /over a limit/)
})

test('a provider error that does not mention images stays a provider error', () => {
  assert.equal(attachmentTurnFailure({ detail: 'connection refused', hadImages: true, provider: 'anthropic' }), null)
  assert.equal(attachmentTurnFailure({ detail: 'image input not supported', hadImages: false, provider: 'x' }), null)
})

test('HTTP 413 from the agent surface reads as a size refusal, not a generic failure', () => {
  const t = attachmentTurnFailure({ status: 413, detail: 'POST body too large', hadImages: true, provider: null })
  assert.ok(t)
  assert.match(t, /too large/i)
  assert.match(t, /16\.0 MB/)
})

// ── Wiring, against the source ──────────────────────────────────────────

test('the composer mounts the attachment chips, the picker, drop and paste', () => {
  const bb = src('components/panels/Blackboard.tsx')
  assert.match(bb, /<ComposerAttachmentChips\b/)
  assert.match(bb, /type="file"/)
  assert.match(bb, /onDrop=/)
  assert.match(bb, /onPaste=/)
  assert.match(bb, /checkPromptLimits\(/)
})

test('the send path carries the prepared attachments to the agent', () => {
  const bb = src('components/panels/Blackboard.tsx')
  assert.match(bb, /processBlackboardMessage\(\s*\w+\s*,\s*\w+\s*\)/, 'Blackboard hands the attachments to the dispatcher')
  const ai = src('lib/ai-client.ts')
  assert.match(ai, /addLine\(withAttachmentRecord\(text, attachments\.map\(recordOf\)\), 'user'\)/, 'the notebook saves the record, not the images')
  assert.match(ai, /\? buildPrompt\(text, attachments\) : text/, 'the agent gets the blocks; the words alone when nothing is attached')
  assert.match(ai, /dispatchTurn\(content\)/, 'the turn dispatches that content')
  assert.match(ai, /rememberThumbs\(lineId, /)
})

test('both retries of a turn resend the same content, images included', () => {
  const acp = src('lib/acp-blackboard.ts')
  const calls = [...acp.matchAll(/await client\.prompt\(([^)]*)\)/g)].map((m) => m[1].trim())
  assert.equal(calls.length, 2, 'the first send and the 429 retry')
  for (const c of calls) assert.equal(c, 'content', 'each sends the turn’s content, never the bare text')
  const client = src('lib/acp-client.ts')
  const retry = client.slice(client.indexOf('async prompt('), client.indexOf('private async promptRequest('))
  assert.equal([...retry.matchAll(/this\.promptRequest\(content\)/g)].length, 2, 'the 404 rebuild resends the same content')
})

test('pdf.js is pinned exactly, and every file the renderer loads from it exists', () => {
  const app = join(dirname(fileURLToPath(import.meta.url)), '..')
  const pkg = JSON.parse(readFileSync(join(app, 'package.json'), 'utf8'))
  assert.match(pkg.dependencies['pdfjs-dist'], /^\d+\.\d+\.\d+$/, 'an exact version, no range')
  const prep = src('lib/attachment-prepare.ts')
  const worker = /import\('(pdfjs-dist\/[^'?]+\.worker\.min\.mjs)\?url'\)/.exec(prep)
  assert.ok(worker, 'the worker is a Vite ?url import')
  assert.ok(existsSync(join(app, 'node_modules', worker[1])), `${worker[1]} exists`)
  // The library and its worker from the same build (legacy: older browsers).
  const lib = /import\('(pdfjs-dist\/[^']+\/pdf\.mjs)'\)/.exec(prep)
  assert.ok(lib, 'the library is imported by path')
  assert.equal(dirname(lib[1]), dirname(worker[1]), 'library and worker from one build')
  assert.ok(existsSync(join(app, 'node_modules', lib[1])), `${lib[1]} exists`)
  // The decoders a scanned drawing needs, and the fonts/CMaps pdf.js asks for.
  for (const [dir, file] of [
    ['wasm', 'openjpeg.wasm'],
    ['wasm', 'jbig2.wasm'],
    ['standard_fonts', 'FoxitDingbats.pfb'],
    ['cmaps', 'Adobe-Japan1-UCS2.bcmap'],
  ]) {
    assert.ok(prep.includes(`/node_modules/pdfjs-dist/${dir}/`), `${dir} is bundled`)
    assert.ok(existsSync(join(app, 'node_modules/pdfjs-dist', dir, file)), `${dir}/${file} exists`)
  }
})

test('the sent line shows the record as chips, the words without the block', () => {
  const line = src('components/panels/BlackboardLine.tsx')
  assert.match(line, /splitAttachments\(/)
  assert.match(line, /<LineAttachmentChips\b/)
})
