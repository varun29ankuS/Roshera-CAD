import { createContext } from 'react'
import type { SketchMesh } from '@/lib/concept-renderer'

/**
 * Where a Part card or a turn header finds the mesh of the part it names.
 * The board's own answer is the viewport's: the tessellation the scene
 * already holds for that part (`PartSketch` reads scene-store). The fixtures
 * gallery has no kernel, so it provides its own dev mesh here; nothing else
 * should. `null` from a resolver means "no mesh for that part": the card then
 * says so and draws nothing -- never a stand-in shape.
 */
export type PartMeshResolver = (partId: number) => SketchMesh | null

export const PartMeshContext = createContext<PartMeshResolver | null>(null)

/**
 * True inside the newest turn that names a part (`TurnView.latest`), the one
 * turn whose Part card may draw the part: the viewport holds the part as it
 * is NOW, so an older card would show today's shape beside that turn's
 * volume and mass. Off by default, so a card outside a board draws nothing.
 */
export const LivePartContext = createContext(false)
