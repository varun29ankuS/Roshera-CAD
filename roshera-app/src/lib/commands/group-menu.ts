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
