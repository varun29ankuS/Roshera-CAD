// Run: node --experimental-strip-types --test test/request-limiter.test.mjs
//
// Measured 2026-12-12: opening a 569-step document fired 337 step-picture
// requests in its first 10 s -- one per step of the history strip, most of
// them scrolled out of sight. They emptied the read budget (144 refused with
// 429) and the history, the notebook and the part list were refused after
// them. A picture now loads when it can be seen, a few at a time.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createLimiter } from '../src/lib/request-limiter.ts'

test('no more than the limit run at once, and the rest wait their turn in order', async () => {
  const limit = createLimiter(2)
  let running = 0
  let most = 0
  const order = []
  const job = (n) => () =>
    new Promise((res) => {
      running += 1
      most = Math.max(most, running)
      order.push(n)
      setTimeout(() => {
        running -= 1
        res(n)
      }, 3)
    })
  const results = await Promise.all([1, 2, 3, 4, 5].map((n) => limit(job(n))))
  assert.deepEqual(results, [1, 2, 3, 4, 5])
  assert.equal(most, 2)
  assert.deepEqual(order, [1, 2, 3, 4, 5], 'first asked, first run')
})

test('a failed job frees its place and its caller sees the failure', async () => {
  const limit = createLimiter(1)
  await assert.rejects(limit(() => Promise.reject(new Error('HTTP 503'))), /503/)
  assert.equal(await limit(() => Promise.resolve('next')), 'next')
})

test('the history strip fetches a picture only when it can be seen, through the limiter', async () => {
  const { readFileSync } = await import('node:fs')
  const { join, dirname } = await import('node:path')
  const { fileURLToPath } = await import('node:url')
  const strip = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'src', 'components', 'panels', 'FilmStrip.tsx'), 'utf8')
  assert.match(strip, /const seen = useSeen\(holder\)/)
  assert.match(strip, /if \(!seen \|\| pictures\.has\(key\)\) return/, 'nothing is fetched before it is seen')
  assert.match(strip, /pictureSlots\(\(\) => fetch\(framePictureUrl\(/, 'and a few at a time')
})
