/**
 * Keys that let another program into your account: Claude, a script, any
 * agent that speaks to Roshera. The server shows a key once, when it is made,
 * and keeps only its first letters.
 */

const KEYS = `${(import.meta as { env?: { VITE_API_URL?: string } }).env?.VITE_API_URL ?? ''}/api/auth/keys`

export interface AgentKey {
  id: string
  name: string
  prefix: string
  created_at: string
  last_used: string | null
  expires_at: string | null
  active: boolean
}

export type KeyResult<T> = { ok: true; value: T } | { ok: false; error: string }

/** How long a key lasts. Null never ends. */
export const KEY_LIVES = [
  { days: 30, label: '30 days' },
  { days: 90, label: '90 days' },
  { days: 365, label: '1 year' },
  { days: null, label: 'No end date' },
] as const

async function ask<T>(url: string, init: RequestInit, failed: string, read: (body: Record<string, unknown>) => T | null): Promise<KeyResult<T>> {
  let res: Response
  try {
    res = await fetch(url, init)
  } catch {
    return { ok: false, error: `Can't reach the Roshera server. ${failed}` }
  }
  const body = (await res.json().catch(() => null)) as Record<string, unknown> | null
  const value = res.ok && body?.success === true ? read(body) : null
  if (value !== null) return { ok: true, value }
  const said = typeof body?.message === 'string' && body.message !== '' ? body.message : null
  return { ok: false, error: said ?? `${failed} (${res.status})` }
}

/** The server makes one of these for the agent on the Blackboard each time it
 *  starts, for a day. Nobody made it here, and ending it stops that agent. */
const OWN_AGENT = 'goose-acp-session'

/** The keys you made that still open the door, newest first. */
export function listAgentKeys(): Promise<KeyResult<AgentKey[]>> {
  return ask(KEYS, {}, 'The keys could not be read.', (b) =>
    Array.isArray(b.keys)
      ? (b.keys as AgentKey[]).filter((k) => k.active && k.name !== OWN_AGENT).sort((x, y) => y.created_at.localeCompare(x.created_at))
      : null,
  )
}

/** Make a key; resolves with the key itself, which is never shown again.
 *  `model` says which agent works with it, so its steps carry its name in the
 *  history; left empty, the history says the author is unknown. */
export function makeAgentKey(name: string, model: string, days: number | null): Promise<KeyResult<string>> {
  const agent = model.trim()
  const body = {
    name: name.trim(),
    ...(days === null ? {} : { expires_in_days: days }),
    ...(agent === '' ? {} : { principal: { kind: 'agent', model: agent } }),
  }
  const init = { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }
  return ask(KEYS, init, 'The key was not made.', (b) => (typeof b.key === 'string' ? b.key : null))
}

/** End a key: whatever uses it is refused from now on. */
export function endAgentKey(id: string): Promise<KeyResult<true>> {
  return ask(`${KEYS}/${encodeURIComponent(id)}`, { method: 'DELETE' }, 'The key still works.', () => true as const)
}

const day = (iso: string) => new Date(iso).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })

/** One line on a key's life. */
export function keyLife(key: AgentKey, now = Date.now()): string {
  const used = key.last_used ? `last used ${day(key.last_used)}` : 'never used'
  if (!key.expires_at) return `${used} · no end date`
  const over = Date.parse(key.expires_at) <= now
  return `${used} · ${over ? 'ended' : 'ends'} ${day(key.expires_at)}`
}
