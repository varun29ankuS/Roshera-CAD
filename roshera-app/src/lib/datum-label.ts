/**
 * A datum's name as the browser shows it. The default reference geometry in
 * plain words that say which plane is which ("Front plane (XZ)", "X axis",
 * "Origin point") -- it read "FrontPlane", "Z-Axis" in a debug-style tree
 * before. A datum a person made keeps the name they gave it.
 * Dependency free (types only), so the tests read it.
 */
import type { DatumDto } from './datums-feed.ts'

const PLANE_WORDS: Record<string, string> = { xz: 'Front plane (XZ)', xy: 'Top plane (XY)', yz: 'Right plane (YZ)' }

export function datumLabel(d: Pick<DatumDto, 'name' | 'kind' | 'is_default' | 'plane_orientation' | 'axis_direction'>): string {
  if (!d.is_default) return d.name
  if (d.kind === 'origin') return 'Origin point'
  if (d.kind === 'plane' && d.plane_orientation && PLANE_WORDS[d.plane_orientation]) return PLANE_WORDS[d.plane_orientation]
  if (d.kind === 'axis' && d.axis_direction) return `${d.axis_direction.toUpperCase()} axis`
  return d.name
}
