import type { CardKind } from './blackboard-cards.ts'

/**
 * Card kinds whose payload is authored as YAML (`roshera:choices`, per
 * `.goosehints` and `ask_choice`). Their body never starts with `{` or `[`,
 * so the JSON test below must not decide for them: until 2026-12-21 it did,
 * and every question card was shown as raw text with no buttons.
 */
const YAML_KINDS: ReadonlySet<CardKind> = new Set<CardKind>(['choices'])

/**
 * Whether a Blackboard card's payload is structured data the card schema
 * should validate, rather than a readable line a tool printed into the
 * card's fence -- e.g. a GD&T verdict "⌖ 0.10mm A B -> IN SPEC (measured
 * 0.00mm)". A plain-text payload is shown as text; only a structured one that
 * fails its schema is reported as invalid (2026-11-19). A YAML kind is always
 * structured: a broken one shows its validation error, never passes as text.
 */
export function isStructuredPayload(kind: CardKind, source: string): boolean {
  const s = source.trimStart()
  if (s.length === 0) return false
  if (YAML_KINDS.has(kind)) return true
  return s.startsWith('{') || s.startsWith('[')
}
