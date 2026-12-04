/**
 * What the agent is doing while it has not yet done anything visible.
 *
 * A turn whose first tool call came 2 min 42 s after the prompt showed the
 * person a shop-floor verb and nothing else (CADGenBench 101, 2026-12-04:
 * "Polishing… · 2 ops"). Two things fix that, and this module holds both
 * rules so the wiring (`acp-blackboard.ts`) and the row
 * (`TurnStatusLine.tsx`) cannot disagree:
 *
 *  - the agent's REASONING, when the ACP stream carries it
 *    (`agent_thought_chunk`), is shown live as a dim, collapsible "thinking"
 *    line under the turn. It is the agent's working, not its reply: it is
 *    never written into the notebook (before this, thought chunks were
 *    joined into the reply line and persisted as authored text);
 *  - when the stream carries none, the silence itself is shown:
 *    "thinking · 2 min 10 s, no tool calls yet".
 *
 * Dependency-free so the node tests import it directly.
 */

/** The turn's thinking state, rebuilt from the ACP updates as they arrive. */
export interface TurnThinking {
  /** The agent's reasoning so far this turn ('' when the stream carried none). */
  thought: string
  /** ACP `tool_call` frames seen this turn. */
  toolCalls: number
  /** Whether any reply text (`agent_message_chunk`) has arrived. */
  replied: boolean
}

export const NO_THINKING: TurnThinking = { thought: '', toolCalls: 0, replied: false }

/** The subset of an ACP `session/update` this module reads. */
export type ThinkingUpdate =
  | { sessionUpdate: 'agent_thought_chunk'; content: { type: string; text?: string } }
  | { sessionUpdate: 'agent_message_chunk'; content: { type: string; text?: string } }
  | { sessionUpdate: 'tool_call' }
  | { sessionUpdate: string }

/** A thought chunk joined onto the thinking so far: a new thought that
 *  opens after a finished sentence starts a new line, a chunk inside a
 *  sentence or a word joins as it came. */
export function joinThought(prev: string, chunk: string): string {
  if (prev === '' || chunk === '') return prev + chunk
  const ended = /[.!?:]$/.test(prev)
  const opensSentence = /^[A-Z*`#]/.test(chunk)
  return ended && opensSentence ? `${prev}\n${chunk}` : prev + chunk
}

/** The thinking state after one update; the same object when the update
 *  does not concern it. */
export function reduceThinking(state: TurnThinking, update: ThinkingUpdate): TurnThinking {
  switch (update.sessionUpdate) {
    case 'agent_thought_chunk': {
      const c = (update as { content?: { type?: string; text?: unknown } }).content
      const chunk = c?.type === 'text' && typeof c.text === 'string' ? c.text : ''
      return chunk ? { ...state, thought: joinThought(state.thought, chunk) } : state
    }
    case 'agent_message_chunk': {
      const c = (update as { content?: { type?: string; text?: unknown } }).content
      const wrote = c?.type === 'text' && typeof c.text === 'string' && c.text !== ''
      return wrote && !state.replied ? { ...state, replied: true } : state
    }
    case 'tool_call':
      return { ...state, toolCalls: state.toolCalls + 1 }
    default:
      return state
  }
}

/** "42 s", "2 min 10 s", "3 min" — the elapsed time said in words. */
export function spokenElapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000))
  if (s < 60) return `${s} s`
  const m = Math.floor(s / 60)
  const r = s % 60
  return r === 0 ? `${m} min` : `${m} min ${r} s`
}

/** The thinking row under the running turn, or null when there is nothing
 *  to say (the agent is already visibly acting or replying). */
export type ThinkingLine =
  | {
      kind: 'thought'
      /** "thinking · 2 min 10 s" */
      label: string
      /** The newest line of the reasoning, for the collapsed row. */
      latest: string
      /** All of it, for the expanded row. */
      full: string
    }
  | {
      kind: 'silent'
      /** "thinking · 2 min 10 s, no tool calls yet" */
      label: string
    }

export function thinkingLine(
  state: TurnThinking,
  elapsedMs: number,
  /** Kernel operations served for this turn (`lib/agent-activity.ts`): on the
   *  claude-code path tools run inside the CLI and no ACP `tool_call` ever
   *  arrives, so these are the tool calls the person can see. */
  opsThisTurn: number,
): ThinkingLine | null {
  const elapsed = spokenElapsed(elapsedMs)
  const thought = state.thought.trim()
  if (thought !== '') {
    const lines = thought.split('\n').map((l) => l.trim()).filter((l) => l !== '')
    return {
      kind: 'thought',
      label: `thinking · ${elapsed}`,
      latest: lines[lines.length - 1] ?? thought,
      full: thought,
    }
  }
  if (state.replied || state.toolCalls > 0 || opsThisTurn > 0) return null
  return { kind: 'silent', label: `thinking · ${elapsed}, no tool calls yet` }
}
