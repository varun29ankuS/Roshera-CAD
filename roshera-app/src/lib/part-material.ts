/**
 * The colour a part is drawn in when nobody chose one. The Ocean & green
 * palette's soft azure-steel (Varun 2026-12-15 chose the palette); it was a
 * light steel grey. One place: the live scene and the timeline's scrub
 * frames both use it.
 */
export const DEFAULT_PART_MATERIAL = {
  color: '#a6c4e4',
  metalness: 0.1,
  roughness: 0.6,
  opacity: 1,
} as const

/** The server's own default diffuse for a new part (0.7, 0.7, 0.75): a part
 *  still in it is one nobody coloured. */
const SERVER_DEFAULT: readonly [number, number, number] = [0.7, 0.7, 0.75]

function hex(rgb: readonly number[]): string {
  return `#${rgb
    .slice(0, 3)
    .map((v) => Math.round(v * 255).toString(16).padStart(2, '0'))
    .join('')}`
}

/** A part's colour from the server's diffuse: its untouched default is drawn
 *  in the app's part colour; a colour a person chose stays as chosen. */
export function partColour(diffuse: readonly [number, number, number, number]): string {
  const isDefault = SERVER_DEFAULT.every((v, i) => Math.abs(diffuse[i] - v) < 1e-3)
  return isDefault ? DEFAULT_PART_MATERIAL.color : hex(diffuse)
}
