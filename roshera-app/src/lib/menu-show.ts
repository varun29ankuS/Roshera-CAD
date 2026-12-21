/**
 * How the app's right-click menu (components/ui/context-menu.tsx) is shown:
 * drawn first at the pointer, unseen, measured, flipped inward where it would
 * leave the window, then shown with its first enabled item focused so the
 * keyboard works at once.
 *
 * Unseen means `opacity: 0`, never `visibility: hidden`. Under reduced motion
 * index.css gives every property a 0.01 ms transition; a visibility still
 * mid-transition computes as hidden, and focus() on an item in a hidden box
 * does nothing -- seen 2026-12-21: the Blackboard's row menus opened with the
 * focus left on the page, so Enter and their keys did nothing. A transparent
 * box can take the focus.
 *
 * DOM-free types, so node's test runner can hold it (test/context-menu-focus).
 */

/** The menu's style before it is measured. */
export function menuHiddenStyle(x: number, y: number): { left: number; top: number; opacity: number } {
  return { left: x, top: y, opacity: 0 }
}

interface MenuBox {
  style: { left: string; top: string; opacity: string }
  getBoundingClientRect(): { width: number; height: number }
  querySelector(selector: string): { focus(): void } | null
}

const MARGIN = 8

/** Place the menu inside the window (vw x vh), show it, focus its first enabled item. */
export function showMenuAndFocus(el: MenuBox, x: number, y: number, vw: number, vh: number): void {
  const rect = el.getBoundingClientRect()
  let nx = x
  let ny = y
  if (nx + rect.width > vw - MARGIN) nx = Math.max(MARGIN, x - rect.width)
  if (ny + rect.height > vh - MARGIN) ny = Math.max(MARGIN, y - rect.height)
  el.style.left = `${nx}px`
  el.style.top = `${ny}px`
  el.style.opacity = '1'
  el.querySelector('[role="menuitem"]:not(:disabled)')?.focus()
}
