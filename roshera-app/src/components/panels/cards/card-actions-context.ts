import { createContext } from 'react'
import type { ConceptBuildAction } from '@/lib/concept-run'

/**
 * Actions a typed card can trigger against its OWN Blackboard line: the
 * Choices cards' answers and the Concept card's build request. Kept as a
 * context (rather than threading callbacks through `MessageMarkdown` /
 * `CardRenderer` props) because only these cards act; every other card is a
 * pure, read-only render of a wire shape.
 *
 * Provided by the owning `BlackboardLine` (which knows the line's id and raw
 * text); absent in read-only contexts such as the fixtures gallery, where a
 * Choices card still renders its buttons but clicking is inert — there is no
 * line to answer.
 */
export interface CardActions {
  /**
   * A Choices card option was clicked. `rawSource` is the EXACT `roshera:choices`
   * fence body the card was rendered from (used to locate that fence, and
   * only that fence, inside the owning line's text — never a fuzzy match).
   * `value` is the clicked option's `value`, sent verbatim as the next turn.
   */
  selectChoice: (rawSource: string, value: string) => void
  /**
   * A DetectedChoicesCard option was clicked — an "Option A: …" enumeration
   * the agent wrote as prose, not a `roshera:choices` fence (see
   * `lib/blackboard-cards.ts`'s `detectEnumeratedChoices`). Unlike
   * `selectChoice`, there is no fence to mark `selected:` on, so this never
   * rewrites the owning line — it only sends `value` (the option's own
   * text) as the next turn, exactly as if it had been typed.
   */
  sendDetectedChoice: (value: string) => void
  /**
   * A Concept card's "Build this one" was clicked. Builds the concept
   * DETERMINISTICALLY (`lib/concept-run.ts`): the playbook's own
   * recipe -> program translation, run against the kernel's REST routes --
   * never a chat turn for a language model to reinterpret. Resolves to the
   * outcome (built / refused / failed) the card shows; the built part's kernel
   * certificate goes on the board. The app never makes geometry itself: the
   * kernel does, or the build refuses.
   */
  buildConcept: ConceptBuildAction
  /**
   * A step row's "Show the part at step N" (StepCard). Absent on the real
   * board, where the row moves the viewport to that timeline step itself; a
   * preview board captures it instead of loading a step from the server.
   */
  showStep?: (sequence: number, label: string) => void
  /**
   * The id of the Blackboard line the card sits on: a concept set the agent
   * gave no id is filed under it, so its build records stay its own
   * (`conceptSetKey`). Absent where there is no line (the fixtures page).
   */
  lineId?: string
  /**
   * Where a Concept card reads its build records (`findConceptBuild`). Absent
   * on the live board, which reads the Blackboard store; the fixtures page
   * passes the lines it captured instead, so it shows only its own builds.
   */
  buildLedger?: readonly { author: string; text: string }[]
  /**
   * Round B3 (2026-12-21): what a row's right-click menu does. Every one goes
   * through here, never straight to the transport, so a preview board (the
   * fixtures gallery) captures it: a click there never sends a turn, never
   * stops one and never writes the notebook. Absent: the item is greyed.
   */
  /** Send words to the agent as the engineer's next message ("Retry at R4.2"). */
  askAgent?: (text: string) => void
  /** Put words in the message box, cursor at the end, nothing sent ("Ask why"). */
  prefillComposer?: (text: string) => void
  /** End the turn that is running (`session/cancel`). */
  stopTurn?: () => void
  /**
   * The engineer edited this line's plan: write `nextText` as the line (the
   * plan fence rewritten, `lib/blackboard-plan.ts`) and tell the agent
   * `message`, recorded on the board as a note, not a new turn.
   */
  editPlan?: (nextText: string, message: string) => void
  /** Copy words to the clipboard. */
  copyText?: (text: string) => void
  /** Open the timeline feature at this step (the feature edit panel). */
  editStep?: (sequence: number) => void
  /** Look up whether the timeline has an editable feature at this step. */
  findFeature?: (sequence: number) => Promise<boolean>
}

export const CardActionsContext = createContext<CardActions | null>(null)

/**
 * A board drawn as a PREVIEW (the fixtures gallery's turn views): its lines'
 * cards act through these actions instead of their own line's, so a click in
 * a preview is captured and shown -- never sent to the agent, never written
 * to the notebook. `null` (the default) everywhere on the real board.
 */
export const BoardPreviewContext = createContext<CardActions | null>(null)
