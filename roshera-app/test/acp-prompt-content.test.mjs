// Run: node --experimental-strip-types --test test/acp-prompt-content.test.mjs
//
// What `AcpClient.prompt` puts on the wire. A text-only turn is the same
// bytes it always was; a turn with attachments carries the content blocks
// (lib/prompt-attachments.ts `buildPrompt`) as `session/prompt`'s `prompt`
// array, unchanged.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { AcpClient } from '../src/lib/acp-client.ts'

/** Replace global fetch: every POST answers 200 with a JSON-RPC result. */
function recordFetch() {
  const calls = []
  const original = globalThis.fetch
  globalThis.fetch = async (input, init = {}) => {
    calls.push({ input: String(input), init })
    const id = JSON.parse(init.body).id
    return new Response(JSON.stringify({ jsonrpc: '2.0', id, result: { stopReason: 'end_turn' } }), {
      status: 200,
      headers: { 'Content-Type': 'application/json' },
    })
  }
  return { calls, restore: () => (globalThis.fetch = original) }
}

function connected() {
  const client = new AcpClient({ acpPath: '/acp', cwd: '/w' })
  client.connectionId = 'conn-1'
  client.sessionId = 'sess-1'
  return client
}

test('a text-only prompt is byte-identical to what the client always sent', async () => {
  const f = recordFetch()
  try {
    const client = connected()
    const out = await client.prompt('Make a 30 mm cube.')
    assert.deepEqual(out, { stopReason: 'end_turn' })
    assert.equal(f.calls.length, 1)
    assert.equal(
      f.calls[0].init.body,
      JSON.stringify({
        jsonrpc: '2.0',
        id: 1,
        method: 'session/prompt',
        params: { sessionId: 'sess-1', prompt: [{ type: 'text', text: 'Make a 30 mm cube.' }] },
      }),
    )
  } finally {
    f.restore()
  }
})

test('a prompt with attachments carries the image blocks in session/prompt, in order', async () => {
  const f = recordFetch()
  try {
    const client = connected()
    const blocks = [
      { type: 'text', text: 'Build this.' },
      { type: 'text', text: 'drawing.pdf, page 1 of 1, whole page' },
      { type: 'image', data: 'iVBORw0KGgo=', mimeType: 'image/png' },
      { type: 'text', text: 'photo.jpg' },
      { type: 'image', data: '/9j/4AAQ', mimeType: 'image/jpeg' },
    ]
    await client.prompt(blocks)
    const body = JSON.parse(f.calls[0].init.body)
    assert.equal(body.method, 'session/prompt')
    assert.equal(body.params.sessionId, 'sess-1')
    assert.deepEqual(body.params.prompt, blocks)
  } finally {
    f.restore()
  }
})
