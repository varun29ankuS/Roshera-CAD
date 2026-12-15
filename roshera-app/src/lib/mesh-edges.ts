/**
 * A part's real edges from its display mesh: every triangle carries its
 * kernel face id, so where triangles of two different faces meet is an edge
 * of the part (the boundary between those two faces). Found once per part
 * and chained into lines, so edge picking can light up the edge under the
 * cursor before the click (Varun 2026-12-15: "whats the visual feedback for
 * the user?" -- the hover held only a triangle). The click still resolves the
 * edge on the server from the picked point.
 */

/** A point's key: positions shared by two faces' triangles are duplicated
 *  (each face has its own normals), so they are matched by value. */
const pkey = (x: number, y: number, z: number) => `${Math.round(x * 1e5)},${Math.round(y * 1e5)},${Math.round(z * 1e5)}`

/** Seams by face pair ("a|b", a < b), each a list of point chains (flat xyz). */
export function faceSeams(
  positions: ArrayLike<number>,
  indices: ArrayLike<number> | null,
  faceIds: ArrayLike<number>,
): Map<string, Float32Array[]> {
  const tris = faceIds.length
  const vert = (t: number, k: number) => (indices ? indices[t * 3 + k] : t * 3 + k)
  // Each geometric edge (by its two end points) and the faces whose
  // triangles use it.
  const edges = new Map<string, { a: [number, number, number]; b: [number, number, number]; faces: Set<number> }>()
  for (let t = 0; t < tris; t++) {
    const f = faceIds[t]
    for (let k = 0; k < 3; k++) {
      const i = vert(t, k)
      const j = vert(t, (k + 1) % 3)
      const a: [number, number, number] = [positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]]
      const b: [number, number, number] = [positions[j * 3], positions[j * 3 + 1], positions[j * 3 + 2]]
      const ka = pkey(...a)
      const kb = pkey(...b)
      const key = ka < kb ? `${ka}/${kb}` : `${kb}/${ka}`
      const e = edges.get(key)
      if (e) e.faces.add(f)
      else edges.set(key, { a, b, faces: new Set([f]) })
    }
  }
  // Segments of each face pair.
  const pairs = new Map<string, [number, number, number][][]>()
  for (const e of edges.values()) {
    if (e.faces.size !== 2) continue
    const [f1, f2] = [...e.faces].sort((x, y) => x - y)
    const key = `${f1}|${f2}`
    const list = pairs.get(key) ?? []
    list.push([e.a, e.b])
    pairs.set(key, list)
  }
  // Chain each pair's segments end to end.
  const out = new Map<string, Float32Array[]>()
  for (const [key, segs] of pairs) {
    const byPoint = new Map<string, number[]>()
    segs.forEach((s, n) => {
      for (const p of s) {
        const k = pkey(...p)
        byPoint.set(k, [...(byPoint.get(k) ?? []), n])
      }
    })
    const used = new Set<number>()
    const chains: Float32Array[] = []
    for (let start = 0; start < segs.length; start++) {
      if (used.has(start)) continue
      used.add(start)
      const pts = [segs[start][0], segs[start][1]]
      // Grow from both ends.
      for (const atEnd of [true, false]) {
        for (;;) {
          const tip = atEnd ? pts[pts.length - 1] : pts[0]
          const next = (byPoint.get(pkey(...tip)) ?? []).find((n) => !used.has(n))
          if (next === undefined) break
          used.add(next)
          const [p, q] = segs[next]
          const other = pkey(...p) === pkey(...tip) ? q : p
          if (atEnd) pts.push(other)
          else pts.unshift(other)
        }
      }
      chains.push(Float32Array.from(pts.flat()))
    }
    out.set(key, chains)
  }
  return out
}

function segDist(p: readonly number[], c: Float32Array, i: number): number {
  const [ax, ay, az, bx, by, bz] = [c[i], c[i + 1], c[i + 2], c[i + 3], c[i + 4], c[i + 5]]
  const [dx, dy, dz] = [bx - ax, by - ay, bz - az]
  const len2 = dx * dx + dy * dy + dz * dz
  const t = len2 > 0 ? Math.max(0, Math.min(1, ((p[0] - ax) * dx + (p[1] - ay) * dy + (p[2] - az) * dz) / len2)) : 0
  return Math.hypot(p[0] - (ax + t * dx), p[1] - (ay + t * dy), p[2] - (az + t * dz))
}

/** The seam chain nearest `p` within `reach` (the part's own units), if any. */
export function nearestSeam(seams: Map<string, Float32Array[]>, p: readonly number[], reach: number): { key: string; chain: Float32Array } | null {
  let best: { key: string; chain: Float32Array } | null = null
  let bestD = reach
  for (const [key, chains] of seams) {
    for (const chain of chains) {
      for (let i = 0; i + 5 < chain.length; i += 3) {
        const d = segDist(p, chain, i)
        if (d <= bestD) {
          bestD = d
          best = { key, chain }
        }
      }
    }
  }
  return best
}
