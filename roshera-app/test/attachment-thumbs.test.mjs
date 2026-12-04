// Run: node --experimental-strip-types --test test/attachment-thumbs.test.mjs
//
// The small pictures a sent line shows of what the agent was given
// (lib/attachment-thumbs.ts). The notebook's saved text keeps only names and
// page counts (lib/prompt-attachments.ts `withAttachmentRecord`); the
// thumbnails live beside it, in this browser only, at most 160 px each, and
// never a full-size image.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  MAX_THUMB_CHARS,
  MAX_THUMB_LINES,
  MAX_THUMB_TOTAL_CHARS,
  THUMBS_KEY,
  forgetAllThumbs,
  rememberThumbs,
  thumbsFor,
} from '../src/lib/attachment-thumbs.ts'

function memoryStorage() {
  const m = new Map()
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
    removeItem: (k) => m.delete(k),
    raw: () => m.get(THUMBS_KEY) ?? '',
  }
}

const thumb = (fill = 'T', n = 4000) => 'data:image/jpeg;base64,' + fill.repeat(n)

test('a sent line’s thumbnails come back after a reload, in attachment order', () => {
  forgetAllThumbs()
  const s = memoryStorage()
  rememberThumbs('bb-1', [thumb('A'), null, thumb('B')], s)
  forgetAllThumbs() // the page reloaded: memory is gone, storage is not
  assert.deepEqual(thumbsFor('bb-1', s), [thumb('A'), null, thumb('B')])
  assert.deepEqual(thumbsFor('bb-unknown', s), [])
})

test('what is saved never holds a full-size image: an oversized picture is dropped, the name stays', () => {
  forgetAllThumbs()
  const s = memoryStorage()
  const fullSize = 'data:image/png;base64,' + 'F'.repeat(2_000_000)
  rememberThumbs('bb-2', [fullSize, thumb('S')], s)
  const saved = s.raw()
  assert.ok(!saved.includes('F'.repeat(1000)), 'no full-size data in storage')
  assert.ok(saved.length < MAX_THUMB_CHARS * 2, `stored ${saved.length} chars`)
  assert.deepEqual(thumbsFor('bb-2', s), [null, thumb('S')])
  // Not in memory either: the record is the same in this session and after a reload.
  assert.equal(thumbsFor('bb-2', s)[0], null)
})

test('only image data URLs are kept', () => {
  forgetAllThumbs()
  const s = memoryStorage()
  rememberThumbs('bb-3', ['javascript:alert(1)', 'https://example.com/a.png', thumb('Z')], s)
  assert.deepEqual(thumbsFor('bb-3', s), [null, null, thumb('Z')])
})

test('the store stays bounded: oldest lines go first', () => {
  forgetAllThumbs()
  const s = memoryStorage()
  for (let i = 0; i < MAX_THUMB_LINES + 5; i++) rememberThumbs(`line-${i}`, [thumb('L', 100)], s)
  forgetAllThumbs()
  assert.deepEqual(thumbsFor('line-0', s), [], 'the oldest was evicted')
  assert.equal(thumbsFor(`line-${MAX_THUMB_LINES + 4}`, s).length, 1, 'the newest is kept')
  // A total cap too, so the notebook's own mirror keeps its room.
  forgetAllThumbs()
  const t = memoryStorage()
  const big = thumb('B', MAX_THUMB_CHARS - 40)
  const n = Math.ceil(MAX_THUMB_TOTAL_CHARS / big.length) + 3
  for (let i = 0; i < n; i++) rememberThumbs(`big-${i}`, [big], t)
  assert.ok(t.raw().length <= MAX_THUMB_TOTAL_CHARS + 4096, `stored ${t.raw().length}`)
  forgetAllThumbs()
  assert.equal(thumbsFor(`big-${n - 1}`, t).length, 1)
})

test('storage that throws (private mode, quota) still shows the thumbnails this session', () => {
  forgetAllThumbs()
  const broken = {
    getItem: () => {
      throw new Error('denied')
    },
    setItem: () => {
      throw new Error('quota')
    },
    removeItem: () => {},
  }
  rememberThumbs('bb-4', [thumb('M')], broken)
  assert.deepEqual(thumbsFor('bb-4', broken), [thumb('M')])
})
