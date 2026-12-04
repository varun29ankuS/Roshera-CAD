/**
 * Why an agent turn failed, in the words of whoever failed it.
 *
 * Seen live 2026-12-04: the model provider's safety system declined a turn.
 * goose relayed it as a JSON-RPC error whose `message` carried the provider's
 * words and request id, and whose `data` was `{reason: "turn_failed"}`. That
 * `data` passes as a refusal card, so the Blackboard showed a card reading
 * "turn_failed" and nothing else: the user could not tell a provider decision
 * from a kernel refusal, and had no request id to report.
 *
 * Pure (no store, no DOM), so it runs under node's test runner.
 */

/** The provider's safety system, by the words its refusals carry: "safeguards
 *  flagged this message", a link to the acceptable-use policy, or "usage
 *  policy". Roshera's own refusals (kernel, Cedar) never use these words. */
const PROVIDER_SAFETY_RE = /safeguards?\s+flagged|legal\/aup|acceptable[\s-]use\s+polic|usage\s+polic/i

/** A turn the model provider's safety system declined, said as that: the
 *  provider's decision, not a Roshera, kernel or network fault, with the
 *  provider's words verbatim (they carry the request id to report it by).
 *  `null` for any other failure. */
export function providerSafetyRefusal(detail: string): string | null {
  if (!PROVIDER_SAFETY_RE.test(detail)) return null
  return (
    `The model provider's safety system declined this turn. This is the provider's ` +
    `decision, not a Roshera, kernel or network fault, and nothing was built in this turn.\n\n` +
    `The provider's words, verbatim (quote the request id if you report it):\n\n${detail.trim()}`
  )
}

/** The error's own message when it says something; `null` for an empty one or
 *  the bare JSON-RPC class ("Internal error"), which names no cause. */
export function verbatimTurnError(message: string): string | null {
  const m = message.trim()
  if (m === '' || /^internal error\.?$/i.test(m)) return null
  return m
}
