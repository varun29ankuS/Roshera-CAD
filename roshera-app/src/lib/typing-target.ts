/**
 * Is the key event's target a control the user is typing into or choosing
 * from? The scene's single-key shortcuts (K, Delete, Shift+1..7, ...) must
 * not fire there: the key belongs to the control.
 */
export function isTypingTarget(target: { tagName?: string; isContentEditable?: boolean } | null): boolean {
  if (!target) return false
  return (
    target.tagName === 'INPUT' ||
    target.tagName === 'TEXTAREA' ||
    target.tagName === 'SELECT' ||
    target.isContentEditable === true
  )
}
