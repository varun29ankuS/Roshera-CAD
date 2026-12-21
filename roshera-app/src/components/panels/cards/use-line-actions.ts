import { useCallback, useContext, useMemo } from 'react'
import { stringify as yamlStringify } from 'yaml'
import { processBlackboardMessage, processPlanChange } from '@/lib/ai-client'
import { requestComposerText, sendPrompt } from '@/lib/blackboard-composer'
import { cancelAcpTurn } from '@/lib/acp-blackboard'
import { fetchChapters, type Chapter } from '@/lib/chapters-api'
import { fetchTransport, makeConceptBuildAction } from '@/lib/concept-run'
import { refreshSceneFromServer } from '@/lib/ws-bridge'
import { useBlackboardStore, type BlackboardLine } from '@/stores/blackboard-store'
import { useBranchStore } from '@/stores/branch-store'
import { useHistoryView } from '@/stores/history-view-store'
import { BoardPreviewContext, type CardActions } from './card-actions-context'

/** The API origin ('' = same origin, through the dev proxy). */
const API_BASE = import.meta.env.VITE_API_URL || ''

/** The chapter (feature) whose recorded steps include `sequence`. */
function chapterAt(chapters: readonly Chapter[], sequence: number): Chapter | null {
  for (const c of chapters) {
    if (c.events.includes(sequence)) return c
    const inner = chapterAt(c.instances, sequence)
    if (inner) return inner
  }
  return null
}

async function featureAt(sequence: number): Promise<Chapter | null> {
  const r = await fetchChapters(useBranchStore.getState().activeBranchId)
  return chapterAt(r.chapters, sequence)
}

/**
 * What a card on `line` can do (`CardActions`), on the real board. The
 * owning `BlackboardLine` uses it, and so does a plan slot that draws a row
 * of another line (round B3): a question answered from a plan slot still
 * rewrites ITS line. A preview board (the fixtures gallery) supplies its own
 * actions instead, which capture every click.
 */
export function useLineCardActions(line: BlackboardLine, onCommit: (id: string, text: string) => void): CardActions {
  // Answering a Choices card (`cards/ChoicesCard.tsx`) does two things: sends
  // the clicked option's value as the next turn, and rewrites THIS line's
  // own text so the fence carries `selected: <value>` — the board's normal
  // edit path (`onCommit`), not extra component state, so the answer
  // survives reload and shows in the event log like any other change to the
  // line. `rawSource` is the exact fence body the card rendered from; if it
  // is not found verbatim in the current text, this is a no-op — never guess
  // which fence to rewrite.
  const selectChoice = useCallback(
    (rawSource: string, value: string) => {
      const escaped = rawSource.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
      const fenceRe = new RegExp('```roshera:choices\\n' + escaped + '\\n?```')
      const match = fenceRe.exec(line.text)
      if (match) {
        const selectedLine = yamlStringify({ selected: value }).trimEnd()
        const nextBody = `${rawSource}\n${selectedLine}`
        const nextText =
          line.text.slice(0, match.index) +
          '```roshera:choices\n' +
          nextBody +
          '\n```' +
          line.text.slice(match.index + match[0].length)
        onCommit(line.id, nextText)
      }
      // Through the queue-visible wrapper, not the raw transport: a choice
      // clicked while a turn is in flight shows as received-and-waiting.
      void sendPrompt(value, processBlackboardMessage)
    },
    [line.id, line.text, onCommit],
  )
  // An "Option A: …" enumeration the agent wrote as prose: nothing to
  // rewrite, the option's own text is sent as the next turn.
  const sendDetectedChoice = useCallback((value: string) => {
    void sendPrompt(value, processBlackboardMessage)
  }, [])
  // A Concept card's "Build this one": built DETERMINISTICALLY from the
  // playbook's recipe (`lib/concept-run.ts`), never a chat turn; the outcome
  // goes on the board as a system line.
  const buildConcept = useMemo(
    () =>
      makeConceptBuildAction({
        // Looked up per call, so the auth interceptor installed on window.fetch
        // (lib/auth.ts) always attaches the current token.
        transport: fetchTransport((input, init) => window.fetch(input, init), API_BASE),
        post: (text) => {
          useBlackboardStore.getState().addLine(text, 'system')
        },
        refreshScene: refreshSceneFromServer,
      }),
    [],
  )
  const editPlan = useCallback(
    (nextText: string, message: string) => {
      onCommit(line.id, nextText)
      void sendPrompt(message, processPlanChange)
    },
    [line.id, onCommit],
  )
  const preview = useContext(BoardPreviewContext)
  const own = useMemo<CardActions>(
    () => ({
      selectChoice,
      sendDetectedChoice,
      buildConcept,
      lineId: line.id,
      askAgent: (text) => void sendPrompt(text, processBlackboardMessage),
      prefillComposer: requestComposerText,
      stopTurn: cancelAcpTurn,
      editPlan,
      copyText: (text) => void navigator.clipboard?.writeText(text),
      editStep: (sequence) => {
        void featureAt(sequence).then((c) => {
          if (c) useHistoryView.getState().selectChapter(c.anchor)
        })
      },
      findFeature: async (sequence) => (await featureAt(sequence)) !== null,
    }),
    [selectChoice, sendDetectedChoice, buildConcept, line.id, editPlan],
  )
  return preview ?? own
}
