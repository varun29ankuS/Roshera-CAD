/**
 * The three origin planes a new sketch can start on, as the viewport's pick
 * tiles draw them: each tile is a square in its local first quadrant, turned
 * onto its plane so it sits in that plane's POSITIVE quadrant -- XY in +X/+Y,
 * XZ in +X/+Z, YZ in +Y/+Z. (YZ used a 90 degree turn about Y alone, which
 * took the square's X side to -Z: its tile sat below the XY plane, Varun
 * 2026-12-15: "why is the yz plane shown in the negative direction?")
 * Rotations are three.js Euler angles, XYZ order.
 */
export type OriginPlaneId = 'xy' | 'xz' | 'yz'

export const ORIGIN_PLANES: { id: OriginPlaneId; label: string; color: string; rotation: [number, number, number] }[] = [
  { id: 'xy', label: 'XY', color: '#3b82f6', rotation: [0, 0, 0] },
  // Local Y onto +Z: a quarter turn about X.
  { id: 'xz', label: 'XZ', color: '#22c55e', rotation: [Math.PI / 2, 0, 0] },
  // Local X onto +Y and local Y onto +Z: a quarter turn about Z, then about Y.
  { id: 'yz', label: 'YZ', color: '#ef4444', rotation: [0, Math.PI / 2, Math.PI / 2] },
]
