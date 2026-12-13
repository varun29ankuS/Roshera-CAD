/**
 * The request bodies of the modelling operations, built in one place: the
 * commit (`lib/model-actions`) sends them to the operation's own endpoint,
 * and the preview (`lib/tools/tools.ts`) sends the very same body to
 * `POST /api/geometry/preview` with its `op` -- so the ghost is what OK
 * makes, never a near miss (2026-12-12).
 *
 * Dependency free (`test/operation-bodies.test.mjs`).
 */

export type Axis = 'x' | 'y' | 'z'
export type Plane = 'xy' | 'yz' | 'xz'

type Vec3 = [number, number, number]

const AXIS: Record<Axis, Vec3> = { x: [1, 0, 0], y: [0, 1, 0], z: [0, 0, 1] }
const PLANE_NORMAL: Record<Plane, Vec3> = { xy: [0, 0, 1], yz: [1, 0, 0], xz: [0, 1, 0] }

/** The world axis as a direction. */
export const axisVector = (axis: Axis): Vec3 => [...AXIS[axis]]

export const bodies = {
  fillet: (object: string, edges: number[], radius: number) => ({ object, edges, radius }),
  filletVariable: (object: string, edges: number[], radii: number[]) => ({ object, edges, radii }),
  filletLinear: (object: string, edges: number[], start: number, end: number) => ({
    object,
    edges,
    radius: { kind: 'linear' as const, start, end },
  }),
  filletStations: (object: string, edges: number[], samples: [number, number][]) => ({
    object,
    edges,
    radius: { kind: 'variable' as const, samples },
  }),
  chamfer: (object: string, edges: number[], distance: number) => ({ object, edges, distance }),
  shell: (object: string, thickness: number) => ({ object, thickness }),
  mirror: (object: string, plane: Plane) => ({ object, plane_origin: [0, 0, 0] as Vec3, plane_normal: [...PLANE_NORMAL[plane]] as Vec3 }),
  linearPattern: (object: string, axis: Axis, spacing: number, count: number) => ({ object, direction: axisVector(axis), spacing, count }),
  sketchExtrude: (fromSketch: number, distance: number) => ({ from_sketch: fromSketch, distance }),
  circularPattern: (object: string, axis: Axis, count: number, totalAngleRad: number) => ({
    object,
    axis_origin: [0, 0, 0] as Vec3,
    axis: axisVector(axis),
    count,
    total_angle: totalAngleRad,
  }),
}

/** The preview's name for each operation (the server's `op`). */
export const PREVIEW_OP = {
  fillet: 'fillet',
  chamfer: 'chamfer',
  shell: 'shell',
  mirror: 'mirror',
  linearPattern: 'pattern/linear',
  circularPattern: 'pattern/circular',
  sketchExtrude: 'sketch_extrude',
} as const

/** A preview request: the commit's body and the operation's name. */
export function previewBody<B extends object>(op: (typeof PREVIEW_OP)[keyof typeof PREVIEW_OP], body: B): B & { op: string } {
  return { ...body, op }
}
