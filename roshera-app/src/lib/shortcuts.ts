/**
 * The app's keys: ONE dispatcher, generated from the command registry (U1,
 * vault specs/2026-12-12-command-registry-u1.md).
 *
 * A key press means the command whose shortcut it is in the place you are
 * (`lib/commands/core` `commandForKey`): the part scene's keys only where
 * the scene is on screen, undo and redo wherever the document's history is,
 * Ctrl+K everywhere -- also while a field has the focus, and nothing else
 * then (`isTypingTarget`). While a sketch shape is being drawn, a digit or
 * Tab types its size (`startTypingSize`). While a sketch is open its own keys are the
 * sketch's (the sketch bench's listener; the older sketch panel's), so none
 * of these reach the part or the timeline. It replaced a hand-written
 * switch that let the older sketch panel's 1/2/3, Delete and Esc ALSO
 * change the pick mode, delete the selected parts and deselect.
 */

import { useEffect } from 'react'
import { availability, commandForKey } from '@/lib/commands/core'
import { CATALOG } from '@/lib/commands/catalog'
import { appState, runCommand } from '@/lib/commands/app'
import { isTypingTarget } from '@/lib/typing-target'
import { startTypingSize } from '@/stores/sketch-bench-store'

export function useKeyboardShortcuts() {
  useEffect(() => {
    function handleKeyDown(e: KeyboardEvent) {
      // A digit or Tab while a sketch shape is drawn types its size (the
      // size tag at the shape takes the keys from there).
      if (!isTypingTarget(e.target as HTMLElement) && startTypingSize(e)) {
        e.preventDefault()
        return
      }
      const command = commandForKey(CATALOG, appState().context, e)
      if (!command) return
      if (!command.whileTyping && isTypingTarget(e.target as HTMLElement)) return
      if (command.quiet && availability(command, appState()) !== null) return
      e.preventDefault()
      void runCommand(command.id)
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [])
}
