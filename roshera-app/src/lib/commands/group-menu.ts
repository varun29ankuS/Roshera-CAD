/**
 * What a ribbon group's ▾ lists: only the tools NOT already on the ribbon,
 * in the group's own sections (Varun 2026-12-14: "why does clicking the
 * arrow to expand a tool group just open the same list again instead of
 * showing the remaining tools?"). A section left empty goes; a group with
 * nothing beyond its buttons has no list, and so no ▾.
 * Dependency free (types only), so the tests read it.
 */
import type { MenuSection, RibbonGroup } from './ribbon.ts'

export function menuBeyondFace(group: RibbonGroup): MenuSection[] {
  const onFace = new Set<string>(group.shown)
  return group.menu
    .map((section) => ({ ...section, ids: section.ids.filter((id) => !onFace.has(id)) }))
    .filter((section) => section.ids.length > 0)
}

/** How a group's buttons sit on the ribbon: up to three large; past that the
 *  first two large and the rest small, three to a column -- every tool shows
 *  and the face still fits a screen (with every SolidCraft tool in, a face of
 *  large buttons ran ~2,800 px and scrolled sideways). */
export function faceLayout<T>(shown: readonly T[]): { large: T[]; small: T[] } {
  if (shown.length <= 3) return { large: [...shown], small: [] }
  return { large: shown.slice(0, 2), small: shown.slice(2) }
}

/** A group's face when space is short: its first two tools and up to `cap`
 *  small ones (`cap` < 0: only the first). What leaves the face is in the
 *  group's arrow (`menuBeyondFace` of the capped group). The ribbon lowers the
 *  cap until the tab fits the screen -- no sideways scroll (Varun
 *  2026-12-15: "make sure everything is available in single screen"). */
export function capFace<T>(shown: readonly T[], cap: number): T[] {
  if (cap < 0) return shown.slice(0, 1)
  return shown.slice(0, 2 + cap)
}
