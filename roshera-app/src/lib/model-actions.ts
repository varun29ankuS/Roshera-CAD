/**
 * The model tools' actions: every request the Solid ribbon's commands send
 * to the kernel (create, boolean, fillet, chamfer, shell, pattern, mirror,
 * measure, mass properties, interference, section). The command registry
 * runs them (lib/commands); they moved here from the old tool rail.
 */

import { bodies } from '@/lib/operation-bodies'
import { useBlackboardStore } from '@/stores/blackboard-store'
import { useSceneStore } from '@/stores/scene-store'
import { measureFaces, MeasureRefusalError } from '@/lib/measure-api'

// ─── Direct geometry API (bypasses NLP pipeline) ────────────────────

const API_BASE = `${import.meta.env.VITE_API_URL || ''}/api`

/**
 * Send a structured geometry command directly to the REST API.
 * Deterministic operations (create primitive, boolean, export) don't need
 * NLP parsing — this eliminates latency and misinterpretation risk.
 *
 * Backend remains the single source of truth: the kernel mutates topology,
 * registers the new object, and broadcasts `ObjectCreated` over the
 * WebSocket. `ws-bridge.ts` consumes that frame and adds the object to
 * the local scene store with the full mesh + per-triangle `faceIds` map.
 * This function never adds objects locally — doing so would (a) duplicate
 * the entry on the WS broadcast and (b) drop `faceIds` because the REST
 * response shape predates per-triangle face mapping.
 *
 * A refused create is reported as refused (it used to be re-sent to the AI
 * pipeline as a prompt).
 */
export async function sendDirectGeometry(
  shapeType: string,
  parameters: Record<string, number>,
) {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const label = `${shapeType} (${Object.entries(parameters).map(([k, v]) => `${k} ${v}`).join(', ')})`

  addLine(`Creating ${label}.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        shape_type: shapeType,
        parameters,
        position: [0, 0, 0],
      }),
    })

     
    if (!resp.ok) {
      const errBody = await resp.text().catch(() => '')
       
      throw new Error(`${resp.status} ${errBody}`)
    }

    const data = await resp.json()
     
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }

    const stats = data.stats
      ? ` (${data.stats.vertex_count} verts, ${data.stats.triangle_count} tris, ${data.stats.tessellation_ms} ms)`
      : ''
    addLine(`Created ${shapeType}${stats}.`, 'system')
  } catch (err) {
    // A refused create is said so -- never re-asked of a language model,
    // which would answer something the person did not ask for.
    addLine(`Could not create the ${shapeType}: ${err instanceof Error ? err.message : String(err)}`, 'system')
  } finally {
    useBlackboardStore.getState().setProcessing(false)
  }
}

/**
 * Run a boolean operation against the two currently-selected objects
 * via the REST API. The kernel consumes both operands, broadcasts
 * `ObjectDeleted` for each, then broadcasts `ObjectCreated` for the
 * result — `ws-bridge.ts` reconciles the local scene store. This
 * function does not mutate scene state directly; doing so would
 * duplicate the result on the WS broadcast and drop the per-triangle
 * `faceIds` map (the REST response predates that field).
 */
export async function sendDirectBoolean(
  operation: 'union' | 'intersection' | 'difference',
) {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)
  const opLabel = operation[0].toUpperCase() + operation.slice(1)

  if (selectedIds.length < 2) {
    addLine(`Select two objects before running ${operation}.`, 'system')
    return
  }

  const [a, b] = selectedIds
  addLine(`${opLabel} of ${a.slice(0, 6)} and ${b.slice(0, 6)}.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/boolean`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ operation, object_a: a, object_b: b }),
    })

    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }

    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }

    const stats = data.stats
      ? ` (${data.stats.vertex_count} verts, ${data.stats.triangle_count} tris, ${data.stats.tessellation_ms} ms)`
      : ''
    addLine(`${opLabel} complete${stats}.`, 'system')
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`${opLabel} failed: ${msg}`, 'system')
  } finally {
    useBlackboardStore.getState().setProcessing(false)
  }
}

/**
 * Hollow the currently-selected solid via the existing direct REST
 * endpoint — a deterministic op that needs no AI provider at all.
 * Same swap-UUID semantics as the boolean handler:
 * the kernel registers a fresh UUID for the hollow solid and the
 * frontend's WS bridge reconciles the scene store.
 */
export async function sendDirectShell(thickness: number): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Shell.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Shell.' }
  }
  if (!Number.isFinite(thickness) || thickness <= 0) {
    addLine(`Shell thickness must be a positive number — got ${thickness}.`, 'system')
    return { ok: false, reason: `Shell thickness must be a positive number — got ${thickness}.` }
  }

  const [object] = selectedIds
  addLine(`Shelling ${object.slice(0, 6)} to a wall thickness of ${thickness}.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/shell`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.shell(object, thickness)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(`Shelled ${object.slice(0, 6)} to a wall thickness of ${thickness}.`, 'system')
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Shell failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Mirror the currently-selected solid across a coordinate plane. The
 * kernel mirror op is in-place; the backend swaps the public UUID so
 * viewers see a fresh ObjectCreated frame (no ObjectUpdated frame
 * exists in the protocol yet). Plane defaults to XY (mirror through
 * the world Z=0 plane).
 */
/** What a tool's commit learns: done, or the kernel's reason it refused. */
export type ActionResult = { ok: true } | { ok: false; reason: string }

export async function sendDirectMirror(plane: 'xy' | 'yz' | 'xz' = 'xy'): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Mirror.', 'system')
    return { ok: false, reason: 'Select one part' }
  }

  const [object] = selectedIds

  addLine(`Mirroring ${object.slice(0, 6)} across the ${plane.toUpperCase()} plane.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/mirror`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.mirror(object, plane)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(`Mirrored ${object.slice(0, 6)} across the ${plane.toUpperCase()} plane.`, 'system')
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Mirror failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST fillet against the currently picked edges of the
 * currently selected solid. Reads `subElementSelections` from the
 * scene store, filters to `type === 'edge'` matching the selected
 * solid, and POSTs `{object, edges, radius}` to
 * `/api/geometry/fillet`. Surfaces a clear chat message if no
 * edges are picked instead of routing through the NLP pipeline.
 */
export async function sendDirectFillet(radius: number): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const sceneState = useSceneStore.getState()
  const selectedIds = Array.from(sceneState.selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Fillet.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Fillet.' }
  }
  if (!Number.isFinite(radius) || radius <= 0) {
    addLine('Fillet radius must be a positive number.', 'system')
    return { ok: false, reason: 'Fillet radius must be a positive number.' }
  }

  const [object] = selectedIds
  const edges = sceneState.subElementSelections
    .filter((s) => s.type === 'edge' && s.objectId === object)
    .map((s) => s.index)

  if (edges.length === 0) {
    addLine(
      'Pick one or more edges (Edge selection mode → click edges) before running Fillet.',
      'system',
    )
    return { ok: false, reason: 'Pick one or more edges (Edge selection mode → click edges) before running Fillet.' }
  }

  addLine(
    `Filleting ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} at radius ${radius}.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/fillet`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.fillet(object, edges, radius)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(
      `Filleted ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} at radius ${radius}.`,
      'system',
    )
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Fillet failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Per-edge fillet — each picked edge gets its own constant radius.
 * Mirrors `sendDirectFillet` but ships the new `radii` array shape
 * that the api-server routes to a per-edge kernel dispatch loop.
 *
 * `radii` is expected to be parallel to the picked-edge list in pick
 * order; the Fillet tool builds it that way (lib/tools/tools.ts). We re-read the live edge
 * list here for defence-in-depth: if the selection changed between
 * dialog construction and Apply, we surface a clear error instead of
 * dispatching a mis-aligned payload.
 */
export async function sendDirectFilletVariable(radii: number[]): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const sceneState = useSceneStore.getState()
  const selectedIds = Array.from(sceneState.selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Fillet.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Fillet.' }
  }

  const [object] = selectedIds
  const edges = sceneState.subElementSelections
    .filter((s) => s.type === 'edge' && s.objectId === object)
    .map((s) => s.index)

  if (edges.length === 0) {
    addLine(
      'Pick one or more edges (Edge selection mode → click edges) before running Fillet.',
      'system',
    )
    return { ok: false, reason: 'Pick one or more edges (Edge selection mode → click edges) before running Fillet.' }
  }
  if (radii.length !== edges.length) {
    addLine(
      `Picked ${edges.length} edges but got ${radii.length} radii — reopen the dialog and try again.`,
      'system',
    )
    return { ok: false, reason: `Picked ${edges.length} edges but got ${radii.length} radii — reopen the dialog and try again.` }
  }
  if (!radii.every((r) => Number.isFinite(r) && r > 0)) {
    addLine('Every per-edge radius must be a positive finite number.', 'system')
    return { ok: false, reason: 'Every per-edge radius must be a positive finite number.' }
  }

  addLine(
    `Filleting ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with per-edge radii ${radii.join(', ')}.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/fillet`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.filletVariable(object, edges, radii)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(
      `Filleted ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with per-edge radii ${radii.join(', ')}.`,
      'system',
    )
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Fillet failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Linear-profile fillet — single (start, end) pair applied uniformly
 * to every picked edge. Radius interpolates linearly along each edge,
 * which the api-server routes to `BlendRadiusDto::Linear` → kernel
 * `FilletType::Variable(start, end)`.
 *
 * Wire shape: `{ object, edges, radius: { kind: "linear", start, end } }`.
 */
export async function sendDirectFilletLinear(start: number, end: number): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const sceneState = useSceneStore.getState()
  const selectedIds = Array.from(sceneState.selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Fillet.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Fillet.' }
  }
  if (!Number.isFinite(start) || start <= 0 || !Number.isFinite(end) || end <= 0) {
    addLine('Linear fillet endpoints must be positive finite numbers.', 'system')
    return { ok: false, reason: 'Linear fillet endpoints must be positive finite numbers.' }
  }

  const [object] = selectedIds
  const edges = sceneState.subElementSelections
    .filter((s) => s.type === 'edge' && s.objectId === object)
    .map((s) => s.index)

  if (edges.length === 0) {
    addLine(
      'Pick one or more edges (Edge selection mode → click edges) before running Fillet.',
      'system',
    )
    return { ok: false, reason: 'Pick one or more edges (Edge selection mode → click edges) before running Fillet.' }
  }

  addLine(
    `Filleting ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with a linear profile from ${start} to ${end}.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/fillet`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.filletLinear(object, edges, start, end)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(
      `Filleted ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with a linear profile from ${start} to ${end}.`,
      'system',
    )
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Fillet failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Per-station fillet — single `samples` table applied uniformly to
 * every picked edge. The api-server routes the table to
 * `BlendRadiusDto::Variable(samples)` → kernel
 * `FilletType::VariableStations(samples)`, which the rolling-ball
 * solver interpolates across.
 *
 * Wire shape: `{ object, edges, radius: { kind: "variable",
 *               samples: [[s0, r0], [s1, r1], …] } }`.
 *
 * `samples[i]` is `[station ∈ [0, 1], radius > 0]`. Range checks
 * here are defence-in-depth — the dialog already gates Apply on the
 * same predicate and the api-server re-validates at the wire edge.
 */
export async function sendDirectFilletStations(samples: Array<[number, number]>): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const sceneState = useSceneStore.getState()
  const selectedIds = Array.from(sceneState.selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Fillet.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Fillet.' }
  }
  if (samples.length === 0) {
    addLine('Add at least one station/radius row before running Fillet.', 'system')
    return { ok: false, reason: 'Add at least one station/radius row before running Fillet.' }
  }
  const bad = samples.find(
    ([s, r]) =>
      !Number.isFinite(s) ||
      s < 0 ||
      s > 1 ||
      !Number.isFinite(r) ||
      r <= 0,
  )
  if (bad) {
    addLine('Every station must be in [0, 1] with a positive radius.', 'system')
    return { ok: false, reason: 'Every station must be in [0, 1] with a positive radius.' }
  }

  const [object] = selectedIds
  const edges = sceneState.subElementSelections
    .filter((s) => s.type === 'edge' && s.objectId === object)
    .map((s) => s.index)

  if (edges.length === 0) {
    addLine(
      'Pick one or more edges (Edge selection mode → click edges) before running Fillet.',
      'system',
    )
    return { ok: false, reason: 'Pick one or more edges (Edge selection mode → click edges) before running Fillet.' }
  }

  const summary = samples
    .map(([s, r]) => `(${s}, ${r})`)
    .join(', ')

  addLine(
    `Filleting ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with ${samples.length} station${samples.length === 1 ? '' : 's'}: ${summary}.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/fillet`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.filletStations(object, edges, samples)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(
      `Filleted ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} with ${samples.length} station${samples.length === 1 ? '' : 's'}.`,
      'system',
    )
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Fillet failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST chamfer mirroring sendDirectFillet. Equal-distance
 * chamfer (distance1 == distance2 == distance) — most common case.
 */
export async function sendDirectChamfer(distance: number): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const sceneState = useSceneStore.getState()
  const selectedIds = Array.from(sceneState.selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Chamfer.', 'system')
    return { ok: false, reason: 'Select exactly one solid before running Chamfer.' }
  }
  if (!Number.isFinite(distance) || distance <= 0) {
    addLine('Chamfer distance must be a positive number.', 'system')
    return { ok: false, reason: 'Chamfer distance must be a positive number.' }
  }

  const [object] = selectedIds
  const edges = sceneState.subElementSelections
    .filter((s) => s.type === 'edge' && s.objectId === object)
    .map((s) => s.index)

  if (edges.length === 0) {
    addLine(
      'Pick one or more edges (Edge selection mode → click edges) before running Chamfer.',
      'system',
    )
    return { ok: false, reason: 'Pick one or more edges (Edge selection mode → click edges) before running Chamfer.' }
  }

  addLine(
    `Chamfering ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} at distance ${distance}.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/chamfer`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.chamfer(object, edges, distance)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true || !data.object) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(
      `Chamfered ${edges.length} edge${edges.length === 1 ? '' : 's'} of ${object.slice(0, 6)} at distance ${distance}.`,
      'system',
    )
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Chamfer failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST linear pattern. Replicates the selected solid `count`
 * times along `axis` ('x'|'y'|'z') with the given spacing. Backend
 * deep-clones + transforms each instance and broadcasts an
 * ObjectCreated frame per copy.
 */
export async function sendDirectLinearPattern(
  axis: 'x' | 'y' | 'z' = 'x',
  spacing: number = 15,
  count: number = 3,
): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Linear Pattern.', 'system')
    return { ok: false, reason: 'Select one part' }
  }
  const [object] = selectedIds

  addLine(
    `Patterning ${object.slice(0, 6)} × ${count} along ${axis.toUpperCase()} (spacing ${spacing}).`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/pattern/linear`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.linearPattern(object, axis, spacing, count)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(`Linear pattern: created ${data.count} copies of ${object.slice(0, 6)}.`, 'system')
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Linear pattern failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST circular pattern. Replicates the selected solid `count`
 * times around `axis` ('x'|'y'|'z') passing through the world origin,
 * spread over a full revolution by default.
 */
export async function sendDirectCircularPattern(
  axis: 'x' | 'y' | 'z' = 'z',
  count: number = 6,
  totalAngleRad: number = Math.PI * 2,
): Promise<ActionResult> {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Circular Pattern.', 'system')
    return { ok: false, reason: 'Select one part' }
  }
  const [object] = selectedIds

  addLine(
    `Patterning ${object.slice(0, 6)} × ${count} around the ${axis.toUpperCase()}-axis.`,
    'system',
  )
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/geometry/pattern/circular`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(bodies.circularPattern(object, axis, count, totalAngleRad)),
    })
    if (!resp.ok) {
      const errBody = await resp.json().catch(() => ({}))
      throw new Error(errBody?.error || `${resp.status}`)
    }
    const data = await resp.json()
    if (data?.success !== true) {
      throw new Error(data?.error || 'malformed response')
    }
    addLine(`Circular pattern: created ${data.count} copies of ${object.slice(0, 6)}.`, 'system')
    return { ok: true }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Circular pattern failed: ${msg}`, 'system')
    return { ok: false, reason: msg }
  } finally {
    setProcessing(false)
  }
}

/**
 * Kernel-exact interactive measure between the two currently picked
 * FACES (spec section 3, "Interactive measure"). Requires exactly two
 * face sub-element selections (`Face` selection mode → click two
 * faces); each face's objectId resolves to its kernel solid id via
 * `analyticalGeometry.solidId` (the same resolution `PartDimensions`
 * uses), and `SubElementSelection.index` in face mode IS the kernel
 * `FaceId` (see CADMesh's `resolveFaceId`).
 *
 * POSTs `/api/agent/measure`. On success the DimensionRecord-shaped
 * result is pinned in the viewport (`pinMeasurement`) and echoed to
 * the chat. On refusal (422/404) the kernel's `reason` is surfaced
 * VERBATIM — never paraphrased, never approximated with a fallback
 * number.
 */
export async function sendDirectMeasureFaces() {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const scene = useSceneStore.getState()
  const faces = scene.subElementSelections.filter((s) => s.type === 'face')

  if (faces.length !== 2) {
    addLine(
      'Pick exactly two faces (Face selection mode → click two faces) before running Measure.',
      'system',
    )
    return { ok: false, reason: 'Pick exactly two faces (Face selection mode → click two faces) before running Measure.' }
  }

  const [fa, fb] = faces
  const solidA = scene.objects.get(fa.objectId)?.analyticalGeometry?.solidId
  const solidB = scene.objects.get(fb.objectId)?.analyticalGeometry?.solidId
  if (solidA === undefined || solidB === undefined) {
    addLine(
      'Measure needs kernel-backed solids — one of the picked faces belongs to an object without a kernel solid id.',
      'system',
    )
    return { ok: false, reason: 'Measure needs kernel-backed solids — one of the picked faces belongs to an object without a kernel solid id.' }
  }

  addLine(
    `Measuring face ${fa.index} of ${fa.objectId.slice(0, 6)} against face ${fb.index} of ${fb.objectId.slice(0, 6)}.`,
    'system',
  )
  setProcessing(true)

  try {
    const row = await measureFaces(
      { part_id: solidA, kind: 'face', id: fa.index },
      { part_id: solidB, kind: 'face', id: fb.index },
    )
    useSceneStore.getState().pinMeasurement({
      id: crypto.randomUUID(),
      a: { objectId: fa.objectId, faceId: fa.index },
      b: { objectId: fb.objectId, faceId: fb.index },
      row,
    })
    addLine(`Measured: ${row.label} — pinned in the viewport.`, 'system')
  } catch (err) {
    if (err instanceof MeasureRefusalError) {
      // The kernel's refusal reason, verbatim — no paraphrase.
      addLine(err.reason, 'system')
    } else {
      const msg = err instanceof Error ? err.message : String(err)
      addLine(`Measure failed: ${msg}`, 'system')
    }
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST measure distance between the two currently selected
 * solids. Hits `GET /api/agent/parts/distance/uuid/{a}/{b}`, which
 * resolves both UUIDs to kernel SolidIds and returns center-to-center
 * Euclidean distance, conservative AABB-gap surface-to-surface lower
 * bound, bbox overlap flag, and the unit direction vector from a→b.
 *
 * Pure read — no kernel mutation, no broadcast. Result is rendered
 * inline in the chat panel.
 */
export async function sendDirectMeasureDistance() {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 2) {
    addLine('Select exactly two solids before running Measure Distance.', 'system')
    return
  }

  const [a, b] = selectedIds
  addLine(`Measuring the distance between ${a.slice(0, 6)} and ${b.slice(0, 6)}.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/agent/parts/distance/uuid/${a}/${b}`, {
      method: 'GET',
      headers: { 'Accept': 'application/json' },
    })
    if (!resp.ok) {
      const errBody = await resp.text().catch(() => '')
      throw new Error(errBody || `${resp.status}`)
    }
    const data = await resp.json() as {
      center_to_center: number
      surface_to_surface: number
      bbox_overlap: boolean
      direction: [number, number, number] | null
    }
    const fmt = (n: number, p = 4) => Number.isFinite(n) ? n.toPrecision(p) : 'n/a'
    const dirStr = data.direction
      ? `(${data.direction.map((c) => fmt(c, 3)).join(', ')})`
      : 'coincident'
    addLine(
      `Distance ${a.slice(0, 6)} ↔ ${b.slice(0, 6)}:\n` +
        `• centre-to-centre: ${fmt(data.center_to_center)} mm\n` +
        `• AABB gap (surface lower bound): ${fmt(data.surface_to_surface)} mm\n` +
        `• bbox overlap: ${data.bbox_overlap ? 'yes' : 'no'}\n` +
        `• direction a→b: ${dirStr}`,
      'system',
    )
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Measure distance failed: ${msg}`, 'system')
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST mass properties query against the currently selected
 * solid. Hits `GET /api/agent/parts/uuid/{uuid}/mass`, which resolves
 * the public UUID to the kernel's local SolidId and returns volume,
 * surface area, mass, centre of mass, principal moments, and inertia
 * tensor. Cache-warming on first call (kernel populates per-entity
 * caches during the divergence-theorem integral).
 *
 * Result is rendered as a chat message so the user sees the values
 * inline next to the model. No state mutation — pure read.
 */
export async function sendDirectMassProperties() {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length !== 1) {
    addLine('Select exactly one solid before running Mass Properties.', 'system')
    return
  }

  const [object] = selectedIds
  addLine(`Computing mass properties of ${object.slice(0, 6)}.`, 'system')
  setProcessing(true)

  try {
    const resp = await fetch(`${API_BASE}/agent/parts/uuid/${object}/mass`, {
      method: 'GET',
      headers: { 'Accept': 'application/json' },
    })
    if (!resp.ok) {
      const errBody = await resp.text().catch(() => '')
      throw new Error(errBody || `${resp.status}`)
    }
    const data = await resp.json() as {
      volume: number
      surface_area: number
      mass: number
      material: { name: string; density: number }
      center_of_mass: [number, number, number]
      principal_moments: [number, number, number]
      inertia_tensor: [[number, number, number], [number, number, number], [number, number, number]]
    }
    const fmt = (n: number, p = 4) => Number.isFinite(n) ? n.toPrecision(p) : 'n/a'
    const com = data.center_of_mass.map((c) => fmt(c, 4)).join(', ')
    const pm = data.principal_moments.map((c) => fmt(c, 4)).join(', ')
    addLine(
      `Mass properties of ${object.slice(0, 6)}:\n` +
        `• volume: ${fmt(data.volume)} mm³\n` +
        `• surface area: ${fmt(data.surface_area)} mm²\n` +
        `• mass: ${fmt(data.mass)} g (${data.material.name}, ρ=${fmt(data.material.density)} g/cm³)\n` +
        `• centre of mass: (${com})\n` +
        `• principal moments: (${pm})`,
      'system',
    )
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Mass properties failed: ${msg}`, 'system')
  } finally {
    setProcessing(false)
  }
}

/**
 * Direct REST interference check across every pair of selected solids.
 * For each unordered pair, hits
 * `GET /api/agent/parts/distance/uuid/{a}/{b}` and surfaces every pair
 * whose AABBs overlap (`bbox_overlap === true`) — a conservative
 * indicator: overlap means the parts *may* interfere; no overlap is a
 * fast rejection that they cannot.
 *
 * True surface-to-surface interference detection requires the
 * trimmed-NURBS surface intersection machinery to stabilize (queued
 * kernel work). Until then, the bbox overlap is the cheapest reliable
 * signal — and it's already shipped by the existing distance endpoint.
 */
export async function sendDirectInterference() {
  const { addLine, setProcessing } = useBlackboardStore.getState()
  const selectedIds = Array.from(useSceneStore.getState().selectedIds)

  if (selectedIds.length < 2) {
    addLine('Select two or more solids before running Interference.', 'system')
    return
  }

  addLine(`Checking interference across ${selectedIds.length} parts.`, 'system')
  setProcessing(true)

  // Build the unordered-pair list once; n*(n-1)/2 fetches in parallel.
  const pairs: Array<[string, string]> = []
  for (let i = 0; i < selectedIds.length; i += 1) {
    for (let j = i + 1; j < selectedIds.length; j += 1) {
      pairs.push([selectedIds[i], selectedIds[j]])
    }
  }

  try {
    const results = await Promise.all(
      pairs.map(async ([a, b]) => {
        const resp = await fetch(`${API_BASE}/agent/parts/distance/uuid/${a}/${b}`, {
          method: 'GET',
          headers: { 'Accept': 'application/json' },
        })
        if (!resp.ok) {
          const errBody = await resp.text().catch(() => '')
          return { a, b, error: errBody || `${resp.status}` }
        }
        const data = await resp.json() as {
          center_to_center: number
          surface_to_surface: number
          bbox_overlap: boolean
        }
        return {
          a, b,
          overlap: data.bbox_overlap,
          gap: data.surface_to_surface,
          centerDist: data.center_to_center,
        }
      }),
    )

    const errors = results.filter((r): r is { a: string; b: string; error: string } => 'error' in r)
    const overlapping = results.filter(
      (r): r is { a: string; b: string; overlap: true; gap: number; centerDist: number } =>
        'overlap' in r && r.overlap === true,
    )
    const fmt = (n: number, p = 3) => Number.isFinite(n) ? n.toPrecision(p) : 'n/a'

    if (errors.length > 0) {
      addLine(
        `Interference check: ${errors.length} pair${errors.length === 1 ? '' : 's'} could not be resolved.`,
        'system',
      )
    }

    if (overlapping.length === 0) {
      // Report the verdict WITH its basis: this is an AABB-only rejection,
      // and the closest measured surface-to-surface gap quantifies how
      // much margin backs it. A bare "no interference" would claim more
      // than the kernel evaluated.
      const resolved = results.filter(
        (r): r is { a: string; b: string; overlap: boolean; gap: number; centerDist: number } =>
          'overlap' in r,
      )
      const minGap = resolved.reduce(
        (min, r) => (Number.isFinite(r.gap) && r.gap < min ? r.gap : min),
        Number.POSITIVE_INFINITY,
      )
      const gapNote = Number.isFinite(minGap)
        ? ` Closest surface-to-surface gap: ${fmt(minGap)} mm.`
        : ''
      addLine(
        `No bounding-box overlap across ${resolved.length}/${pairs.length} pair${pairs.length === 1 ? '' : 's'} (AABB check only — surface intersection not evaluated).${gapNote}`,
        'system',
      )
    } else {
      const lines = overlapping.map(
        (r) => `• ${r.a.slice(0, 6)} ↔ ${r.b.slice(0, 6)} — centres ${fmt(r.centerDist)} mm apart`,
      )
      addLine(
        `Possible interference (bounding-box overlap) on ${overlapping.length}/${pairs.length} pair${pairs.length === 1 ? '' : 's'}:\n` +
          lines.join('\n') +
          `\n(Bounding-box overlap is conservative — true surface-to-surface intersection is still pending kernel work.)`,
        'system',
      )
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    addLine(`Interference check failed: ${msg}`, 'system')
  } finally {
    setProcessing(false)
  }
}

/**
 * Toggle the frontend-only Section View. Flips
 * `sectionView.enabled` on the scene store; CADMesh materials watch
 * the field and slot the cutting plane into their `clippingPlanes`
 * array on the next frame. Renderer-side `localClippingEnabled` is
 * set once in CADViewport.onCreated, so toggling is O(1) and never
 * remounts the canvas.
 *
 * The user gets a chat note so the action has visible feedback even
 * when the section is along the default X-axis at offset 0 and the
 * model already straddles that plane.
 */
export function toggleSectionViewWithFeedback() {
  const { addLine } = useBlackboardStore.getState()
  const scene = useSceneStore.getState()
  const wasEnabled = scene.sectionView.enabled
  scene.toggleSectionView()
  const next = useSceneStore.getState().sectionView
  if (wasEnabled) {
    addLine('Section View off.', 'system')
  } else {
    addLine(
      `Section View on (${next.axis.toUpperCase()}-axis, offset ${next.offset}). ` +
        `Adjust from the panel above the viewport readout.`,
      'system',
    )
  }
}

/**
 * Export the current selection (or whole scene if nothing is selected)
 * directly via `POST /api/export`. Bypasses the NLP pipeline so a
 * missing `ANTHROPIC_API_KEY` (which 5xxs the AI command path) can't
 * block deterministic export operations. Reports success / failure to
 * the Blackboard so the user gets visible feedback either way.
 */

/** Cut `cutter` out of `target` (a boolean difference): the Extrude tool's
 *  Cut. Answers the kernel's reason when it refuses. */
export async function cutWith(target: string, cutter: string): Promise<ActionResult> {
  try {
    const resp = await fetch(`${API_BASE}/geometry/boolean`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ operation: 'difference', object_a: target, object_b: cutter }),
    })
    if (resp.ok) return { ok: true }
    const body = (await resp.json().catch(() => ({}))) as { message?: string; error?: string }
    return { ok: false, reason: body.message ?? body.error ?? `cut refused (HTTP ${resp.status})` }
  } catch (e) {
    return { ok: false, reason: e instanceof Error ? e.message : String(e) }
  }
}
