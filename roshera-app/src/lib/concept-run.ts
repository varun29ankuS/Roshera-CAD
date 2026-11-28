/**
 * "BUILD THIS ONE", DETERMINISTICALLY (Varun 2026-11-28: "this is
 * deterministic software").
 * =====================================================================
 * A concept card's recipe becomes the kernel program the `concepts` playbook
 * teaches, and that program runs against the kernel's REST routes -- code,
 * not a chat message a language model re-reads and rebuilds by hand. The same
 * recipe always sends the same kernel calls.
 *
 *  - THE TRANSLATION is roshera-mcp's own `recipeToProgram`
 *    (roshera-mcp/src/concept_program.ts), imported from its source: the
 *    function the playbook's worked example is generated from. There is no
 *    second copy here to drift.
 *  - THE CHAINING (`$N.key` -> an earlier op's result) is cad_program's own
 *    rule (roshera-mcp/src/program_chaining.ts), imported the same way.
 *  - EACH OP runs on the REST route the MCP tool of that name calls, with the
 *    body that handler sends (roshera-mcp/src/tools/create.ts, inspect.ts,
 *    modify.ts, psketch.ts), and answers with the keys that handler returns
 *    (`part_id`, `object_uuid`, `edge_id`, `csketch_id`) so the program's
 *    placeholders resolve exactly as they do inside cad_program. Only the
 *    verbs the translation can emit are runnable; any other is refused before
 *    the first call.
 *
 * Honesty, the same contract as cad_program: a recipe the translation refuses
 * (a blend) is refused BEFORE any kernel call, with its reason; execution is
 * sequential and STOPS at the first kernel error, quoting it verbatim; there is
 * no rollback -- the ops before the stop are applied and the outcome says so.
 * An op that comes back with an unsound certificate stops the build too: the
 * next op would build on a defect (cad_program's unsound-base gate refuses it
 * there). The built part is then certified the way every part is: its full
 * kernel certificate is read from the route `verify_part` reads. The concept
 * itself is never certified -- only the part the kernel built.
 *
 * Relative `.ts` imports only (no `@/` alias), so a plain node script can run
 * the same executor against a live kernel.
 */

import { recipeToProgram, type ProgramOp } from '../../../roshera-mcp/src/concept_program.ts'
import { substitutePlaceholders } from '../../../roshera-mcp/src/program_chaining.ts'
import type { Concept, ConceptSet } from './concept-recipe.ts'
import type { ImportPerception } from './import-certificate.ts'
import { conceptBoardLine, conceptPartName } from './concept-build.ts'

// ─── the transport (injected: the browser's fetch, a node fetch, a test fake) ──

export type KernelMethod = 'GET' | 'POST'
export interface KernelAnswer {
  status: number
  text: string
}
export type KernelTransport = (method: KernelMethod, path: string, body?: unknown) => Promise<KernelAnswer>

/** A transport over `fetch`: `base` is the API origin ('' = same origin). */
export function fetchTransport(
  fetchFn: typeof fetch,
  base: string,
  headers: Record<string, string> = {},
): KernelTransport {
  return async (method, path, body) => {
    const res = await fetchFn(`${base}${path}`, {
      method,
      headers: { ...headers, ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}) },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    })
    return { status: res.status, text: await res.text() }
  }
}

/** A kernel call that did not answer 2xx: its message is the kernel's, verbatim. */
class KernelCallError extends Error {}

/** One call; a non-2xx is a KernelCallError carrying the body exactly as sent
 *  (the MCP `api()` wording: "<METHOD> <path> → <status>: <body>"). */
async function call(t: KernelTransport, method: KernelMethod, path: string, body?: unknown): Promise<any> {
  let answer: KernelAnswer
  try {
    answer = await t(method, path, body)
  } catch (e) {
    throw new KernelCallError(`${method} ${path} → network error: ${e instanceof Error ? e.message : String(e)}`)
  }
  if (answer.status < 200 || answer.status >= 300) {
    throw new KernelCallError(`${method} ${path} → ${answer.status}: ${answer.text}`)
  }
  if (answer.text.length === 0) return null
  try {
    return JSON.parse(answer.text)
  } catch {
    throw new KernelCallError(`${method} ${path} → ${answer.status}: the answer is not JSON: ${answer.text.slice(0, 200)}`)
  }
}

// ─── the verbs, one per MCP tool the translation emits ──────────────────────

/** What a mutating answer's embedded certificate states: `sound` when it is a
 *  boolean, false for a failed B-Rep check, otherwise null (no verdict). The
 *  MCP `statedSoundness` rule. */
interface Stated {
  sound: boolean | null
  verdict: string | null
}
function statedOf(r: any): Stated {
  const p = r?.perception
  const sound = typeof p?.sound === 'boolean' ? p.sound : p?.brep_valid === false || p?.valid === false ? false : null
  return { sound, verdict: typeof p?.verdict === 'string' ? p.verdict : null }
}
const NO_VERDICT: Stated = { sound: null, verdict: null }

interface OpResult {
  result: Record<string, unknown>
  stated: Stated
}
type Verb = (args: Record<string, any>, t: KernelTransport) => Promise<OpResult>

/** The part an answer names (`solid_id`, else a numeric `id`); when it names
 *  none, the newest part in the model -- the MCP `newestPartId` order. */
async function partIdOf(r: any, t: KernelTransport): Promise<number | null> {
  const named = r?.solid_id ?? r?.id
  if (typeof named === 'number') return named
  const parts = await call(t, 'GET', '/api/agent/parts')
  if (!Array.isArray(parts) || parts.length === 0) return null
  return parts.reduce((m: number, p: any) => Math.max(m, p.id), 0)
}

/** A solid's object uuid from its part id, read from the scene (MCP `uuidForPart`). */
async function uuidForPart(partId: number, t: KernelTransport): Promise<string> {
  const snap = await call(t, 'GET', '/api/scene/snapshot')
  const objects: any[] = Array.isArray(snap?.objects) ? snap.objects : []
  const hit = objects.find((o) => o?.analytical_geometry?.solid_id === partId && typeof o?.id === 'string')
  if (!hit) throw new KernelCallError(`no live solid has part_id ${partId} in the scene`)
  return hit.id as string
}

const PLANES: Record<string, { u: number[]; v: number[] }> = {
  xy: { u: [1, 0, 0], v: [0, 1, 0] },
  xz: { u: [1, 0, 0], v: [0, 0, 1] },
  yz: { u: [0, 1, 0], v: [0, 0, 1] },
}

/** A created solid's answer, shaped as the create_* handlers shape it. */
async function created(r: any, t: KernelTransport): Promise<OpResult> {
  return { result: { object_uuid: r?.object?.id ?? null, part_id: await partIdOf(r, t) }, stated: statedOf(r) }
}

const VERBS: Record<string, Verb> = {
  // create.ts create_box: the plane gives u / v, an explicit center is the base centre.
  create_box: async (a, t) => {
    const p = a.plane === undefined ? PLANES.xy : typeof a.plane === 'string' ? PLANES[a.plane] : { u: a.plane.u_axis, v: a.plane.v_axis }
    if (!p) throw new KernelCallError(`create_box: unknown plane ${JSON.stringify(a.plane)}`)
    if (!Array.isArray(a.center)) throw new KernelCallError('create_box: the concept build always sends an explicit center')
    const r = await call(t, 'POST', '/api/geometry/box', {
      center: a.center,
      u_axis: p.u,
      v_axis: p.v,
      width: a.width,
      depth: a.depth,
      height: a.height,
      name: null,
    })
    return created(r, t)
  },
  // create.ts create_cylinder.
  create_cylinder: async (a, t) => {
    const r = await call(t, 'POST', '/api/geometry/cylinder', {
      center: a.center,
      axis: a.axis,
      radius: a.radius,
      height: a.height,
      name: null,
    })
    return created(r, t)
  },
  // create.ts create_cone.
  create_cone: async (a, t) => {
    const r = await call(t, 'POST', '/api/geometry/cone', {
      center: a.center,
      axis: a.axis ?? [0, 0, 1],
      base_radius: a.base_radius,
      top_radius: a.top_radius ?? 0,
      height: a.height,
      name: null,
    })
    return created(r, t)
  },
  // inspect.ts select_edge: resolves one edge or refuses (ambiguous / not found = non-2xx).
  select_edge: async (a, t) => {
    const r = await call(t, 'POST', `/api/agent/parts/${a.part_id}/select-edge`, {
      curve_kind: a.curve_kind ?? 'any',
      blend: a.blend ?? 'any',
      convexity: a.convexity ?? 'any',
      direction: a.direction ?? null,
      extremal: a.extremal ?? 'none',
      along: a.along ?? null,
      angle_tol_deg: a.angle_tol_deg ?? 12,
    })
    if (typeof r?.edge_id !== 'number') {
      throw new KernelCallError(`select_edge on part ${a.part_id} named no edge: ${JSON.stringify(r)}`)
    }
    return { result: r, stated: NO_VERDICT }
  },
  // modify.ts fillet_edges, explicit edges only (the honest-refuse contract).
  fillet_edges: async (a, t) => {
    if (!Array.isArray(a.edge_ids) || a.edge_ids.length === 0) {
      throw new KernelCallError('fillet_edges: the concept build fillets named edges only')
    }
    const object = await uuidForPart(a.part_id, t)
    const r = await call(t, 'POST', '/api/geometry/fillet', { object, edges: a.edge_ids, radius: a.radius, all_edges: false })
    const id = typeof r?.solid_id === 'number' ? r.solid_id : a.part_id
    return { result: { object_uuid: r?.object?.id ?? object, part_id: id }, stated: statedOf(r) }
  },
  // psketch.ts psketch_begin / psketch_add_entity / psketch_extrude.
  psketch_begin: async (_a, t) => {
    const s = await call(t, 'POST', '/api/csketch', {})
    return { result: { csketch_id: s?.id }, stated: NO_VERDICT }
  },
  psketch_add_entity: async (a, t) => {
    const r = await call(t, 'POST', `/api/csketch/${a.csketch_id}/${a.kind}`, a.params)
    return { result: { id: r?.id }, stated: NO_VERDICT }
  },
  psketch_extrude: async (a, t) => {
    const r = await call(t, 'POST', `/api/csketch/${a.csketch_id}/extrude`, {
      distance: a.distance,
      ...(a.plane !== undefined ? { plane: a.plane } : {}),
      name: null,
    })
    return created(r, t)
  },
  // modify.ts boolean: both operands consumed, the result is a new part.
  boolean: async (a, t) => {
    const r = await call(t, 'POST', '/api/geometry/boolean', { operation: a.op, object_a: a.object_a, object_b: a.object_b })
    return { result: { object_uuid: r?.object?.id ?? null, part_id: await partIdOf(r, t) }, stated: statedOf(r) }
  },
  // modify.ts boolean_many: one boolean per tool against the base, halting at
  // the first step that does not come back sound (no verdict halts too).
  boolean_many: async (a, t) => {
    let last: number | null = null
    let stated: Stated = NO_VERDICT
    const tools: string[] = Array.isArray(a.tools) ? a.tools : []
    for (let i = 0; i < tools.length; i++) {
      const r = await call(t, 'POST', '/api/geometry/boolean', { operation: a.op, object_a: a.base, object_b: tools[i] })
      last = await partIdOf(r, t)
      stated = statedOf(r)
      if (stated.sound !== true) {
        throw new KernelCallError(
          `boolean_many halted at step ${i + 1} of ${tools.length} (${tools[i]}): ` +
            (stated.sound === false ? `the result is unsound: ${stated.verdict ?? 'no verdict text'}` : 'the result carries no verdict'),
        )
      }
    }
    return { result: { object_uuid: a.base, part_id: last }, stated }
  },
}

/** The verbs this executor runs -- exactly the tools `recipeToProgram` emits. */
export const CONCEPT_BUILD_TOOLS: readonly string[] = Object.keys(VERBS)

// ─── the build ──────────────────────────────────────────────────────────────

export interface BuildProgress {
  /** 0-based op index; `total` while the certificate is read. */
  step: number
  total: number
  /** The op's tool, or 'certificate' for the final certificate read. */
  tool: string
}

export type ConceptBuildOutcome =
  | { kind: 'refused'; reason: string }
  | {
      kind: 'built'
      part_id: number
      object_uuid: string
      name: string
      /** Present when naming the part was refused; the part is built regardless. */
      name_error?: string
      /** The full kernel certificate (`/perception?full=1`), or null when it could not be read. */
      perception: ImportPerception | null
      ops: number
    }
  | {
      kind: 'failed'
      /** The op the build stopped at (null: it stopped after the last op). */
      at: number | null
      tool: string | null
      error: string
      /** Ops applied before the stop -- live in the kernel, nothing undone. */
      completed: number
      total: number
    }

type BuildableConcept = Pick<Concept, 'id' | 'title' | 'recipe'>

/** The program the concept builds: the playbook's own translation. */
export function conceptProgram(concept: BuildableConcept) {
  return recipeToProgram(concept.recipe)
}

/**
 * Build `concept` through the kernel. Refuses before any call when the
 * translation refuses; otherwise runs every op in order, stops at the first
 * kernel error or unsound op, then names the part and reads its certificate.
 */
export async function runConceptBuild(
  concept: BuildableConcept,
  transport: KernelTransport,
  onProgress?: (p: BuildProgress) => void,
): Promise<ConceptBuildOutcome> {
  const program = conceptProgram(concept)
  if ('refused' in program) return { kind: 'refused', reason: program.reason }
  const ops: ProgramOp[] = program.ops
  const total = ops.length
  const foreign = ops.findIndex((o) => !(o.tool in VERBS))
  if (foreign >= 0) {
    return {
      kind: 'failed',
      at: foreign,
      tool: ops[foreign].tool,
      error: `'${ops[foreign].tool}' is not a verb the concept build runs (${CONCEPT_BUILD_TOOLS.join(', ')}); nothing was sent`,
      completed: 0,
      total,
    }
  }

  const results: (Record<string, unknown> | null)[] = []
  for (let i = 0; i < total; i++) {
    const op = ops[i]
    onProgress?.({ step: i, total, tool: op.tool })
    const stop = (error: string): ConceptBuildOutcome => ({ kind: 'failed', at: i, tool: op.tool, error, completed: i, total })
    let args: Record<string, any>
    try {
      args = substitutePlaceholders(op.args, i, results) as Record<string, any>
    } catch (e) {
      return stop(`placeholder resolution failed: ${e instanceof Error ? e.message : String(e)}`)
    }
    let done: OpResult
    try {
      done = await VERBS[op.tool](args, transport)
    } catch (e) {
      return stop(e instanceof Error ? e.message : String(e))
    }
    if (done.stated.sound === false && i < total - 1) {
      return stop(
        `the result came back unsound: ${done.stated.verdict ?? 'no verdict text'} -- the next op would build on a defect, so the build stops here`,
      )
    }
    results[i] = done.result
  }

  const last = results[total - 1] ?? {}
  const partId = last.part_id
  const uuid = last.object_uuid
  if (typeof partId !== 'number' || typeof uuid !== 'string') {
    return {
      kind: 'failed',
      at: null,
      tool: null,
      error: `the last op (${ops[total - 1].tool}) named no part: ${JSON.stringify(last)}`,
      completed: total,
      total,
    }
  }

  // Say what the result IS (a boolean's result inherits its base's name).
  const name = conceptPartName(concept)
  let nameError: string | undefined
  try {
    await call(transport, 'POST', `/api/parts/uuid/${encodeURIComponent(uuid)}/name`, { name })
  } catch (e) {
    nameError = e instanceof Error ? e.message : String(e)
  }

  // The certificate, from the route verify_part reads. A read that fails is
  // reported as not-run (null), never as a pass.
  onProgress?.({ step: total, total, tool: 'certificate' })
  let perception: ImportPerception | null = null
  try {
    perception = (await call(transport, 'GET', `/api/agent/parts/${partId}/perception?full=1`)) as ImportPerception | null
  } catch {
    perception = null
  }

  return {
    kind: 'built',
    part_id: partId,
    object_uuid: uuid,
    name: nameError === undefined ? name : `part ${partId}`,
    ...(nameError !== undefined ? { name_error: nameError } : {}),
    perception,
    ops: total,
  }
}

// ─── the card's action ──────────────────────────────────────────────────────

export interface ConceptBuildDeps {
  transport: KernelTransport
  /** Put a line on the Blackboard (as the system, not the agent). */
  post: (text: string) => void
  /** Re-read the scene so the viewport shows the built part. */
  refreshScene: () => Promise<void>
}

export type ConceptBuildAction = (
  concept: BuildableConcept,
  /** The set, with the key its build record is filed under (`conceptSetKey`). */
  set: Pick<ConceptSet, 'id' | 'title'> & { key?: string },
  onProgress?: (p: BuildProgress) => void,
) => Promise<ConceptBuildOutcome>

/**
 * What "Build this one" does: run the build, show the built part, and put the
 * outcome on the board -- for a built part, its kernel certificate card; for a
 * refusal or a failure, the reason verbatim. Never a chat turn.
 */
export function makeConceptBuildAction(deps: ConceptBuildDeps): ConceptBuildAction {
  return async (concept, set, onProgress) => {
    const outcome = await runConceptBuild(concept, deps.transport, onProgress)
    if (outcome.kind === 'built' || (outcome.kind === 'failed' && outcome.completed > 0)) {
      try {
        await deps.refreshScene()
      } catch {
        // The kernel state stands either way; the viewport catches up on its next sync.
      }
    }
    deps.post(conceptBoardLine(set, concept, outcome))
    return outcome
  }
}
