/**
 * Simulation: set up a linear static study on a part, run it on the kernel
 * (`POST /api/agent/parts/{id}/sim/static`, `sim_engine::run::StaticReport`)
 * and read the answer in an engineer's words.
 *
 * The verdict is the kernel's: holds / fails against the goal, or
 * undecided WITH ITS REASON. An undecided study is never shown as a pass,
 * and no safety factor is shown that the kernel did not give.
 */

const API_HOST: string =
  (import.meta as { env?: { VITE_API_URL?: string } }).env?.VITE_API_URL ?? ''

export type Vec3 = [number, number, number]

// ─── The kernel's types (sim-engine, serde shapes) ──────────────────────

export type SupportKind = 'fixed' | 'bolt_clamp' | 'pin' | 'slider'
export type Spread = 'even' | 'bearing'

export interface Study {
  supports: { kind: SupportKind; faces: number[] }[]
  loads: { faces: number[]; force_n: Vec3; spread: Spread }[]
  material: {
    name: string
    youngs_modulus_mpa: number
    poisson_ratio: number
    yield_strength_mpa?: number
    source?: string
    yield_basis?: YieldBasis
  }
  goal: { min_safety_factor: number }
  mesh: MeshControl
  accuracy?: { stress: number; displacement: number }
}

/** The mesh settings (sim-engine `MeshControl`). */
export interface MeshControl {
  size_mm?: number
  curve_elements?: number
  local?: { faces: number[]; size_mm: number }[]
  refine_at_peak?: boolean
  max_refinements?: number
  node_budget?: number
}

export interface MeshStats {
  size_mm: number
  nodes: number
  elements: number
  boundary_deviation_mm: number
  mesher_seconds: number
  /** Element shape, normalised mean ratio: 1 = regular, toward 0 = sliver. */
  quality_min?: number
  quality_mean?: number
  /** Elements below 0.2. */
  poor_elements?: number
}

export interface RunResult {
  mesh: MeshStats
  max_displacement_mm: number
  peak_von_mises_mpa: number
  peak_at: Vec3
  reaction_total_n: Vec3
  load_on_held_n: Vec3
  solver_seconds: number
}

export interface SurfaceField {
  positions: Vec3[]
  displacement: Vec3[]
  von_mises: number[]
  triangles: Vec3[]
  faces: number[]
  min_von_mises: number
  max_von_mises: number
}

export type Verdict =
  | { verdict: 'holds'; safety_factor: number; required: number }
  | { verdict: 'fails'; safety_factor: number; required: number }
  | { verdict: 'undecided'; reason: string }

export interface EngineInfo {
  name: string
  program: string
  version: string
  interim: boolean
}

export interface StaticReport {
  verdict: Verdict
  checks: { name: string; passed: boolean; detail: string }[]
  coarse: RunResult
  fine: RunResult
  engines: { mesher: EngineInfo; solver: EngineInfo }
  face_pids: [number, string][]
  assumptions: string[]
  field: SurfaceField
  /** Runs refined at the peak after the two approved meshes (the verdict
   *  reads the last); absent or empty when the peak settled on them. */
  refined?: RunResult[]
}

/** The run a report's numbers come from: the last refinement, else the
 *  fine (proving) mesh. */
export function finalRun(report: StaticReport): RunResult {
  const r = report.refined ?? []
  return r.length > 0 ? r[r.length - 1] : report.fine
}

// ─── The set-up as the person enters it ─────────────────────────────────

/** Directions a load can be given in: along a model axis, or pushing into
 *  the loaded face (against its outward normal). */
export type LoadDirection = '+x' | '-x' | '+y' | '-y' | '+z' | '-z' | 'into' | 'out' | 'given'

export const LOAD_DIRECTIONS: { id: LoadDirection; label: string }[] = [
  { id: 'into', label: 'Into the face' },
  { id: '-z', label: '−Z (down)' },
  { id: '+z', label: '+Z (up)' },
  { id: '+x', label: '+X' },
  { id: '-x', label: '−X' },
  { id: '+y', label: '+Y' },
  { id: '-y', label: '−Y' },
]

export const SUPPORT_KINDS: { id: SupportKind; label: string; hint: string; solved: boolean }[] = [
  { id: 'fixed', label: 'Fixed', hint: 'Held in every direction: welded, bonded, clamped hard', solved: true },
  { id: 'bolt_clamp', label: 'Bolted', hint: 'A bolt clamps these faces (washer face, hole wall) to a rigid frame', solved: true },
  { id: 'pin', label: 'Pin', hint: 'A pin in a hole: the hole wall held radially, free to turn and slide on the pin', solved: true },
  { id: 'slider', label: 'Slider', hint: 'Rests on a surface: held along its normal only, free to slide across it', solved: true },
]

export interface SupportEntry {
  kind: SupportKind
  faces: number[]
}

export interface LoadEntry {
  faces: number[]
  direction: LoadDirection
  /** Total force, N (positive). */
  newtons: number
  spread: Spread
  /** The loaded faces' outward normal (area-weighted, model axes), needed
   *  for an 'into' load. */
  normal: Vec3 | null
  /** A 'given' load's total force vector, N -- as an agent set it. */
  given?: Vec3
}

export type YieldBasis = 'specified_minimum' | 'typical'

export interface MaterialEntry {
  name: string
  youngs_modulus_mpa: string
  poisson_ratio: string
  yield_strength_mpa: string
  source: string
  /** From the library: a typical yield makes the safety factor indicative. */
  yieldBasis: YieldBasis | null
}

/** Finer elements near some faces, as the panel holds it. */
export interface LocalEntry {
  faces: number[]
  sizeMm: string
}

export interface Setup {
  supports: SupportEntry[]
  loads: LoadEntry[]
  material: MaterialEntry
  minSafetyFactor: string
  meshSizeMm: string
  /** Elements around a full circle on curved faces ('' = default 12). */
  curveElements: string
  local: LocalEntry[]
  refineAtPeak: boolean
  maxRefinements: string
  nodeBudget: string
  /** Agreement the last two meshes must reach, percent ('' = default). */
  stressPct: string
  displacementPct: string
}

/** The density stops of the mesh slider: element size as a share of the
 *  part's largest extent. */
export const DENSITY: { label: string; divisor: number }[] = [
  { label: 'Very coarse', divisor: 10 },
  { label: 'Coarse', divisor: 14 },
  { label: 'Standard', divisor: 20 },
  { label: 'Fine', divisor: 28 },
  { label: 'Very fine', divisor: 40 },
]

/** The checking and proving mesh sizes the settings ask for (mm): the
 *  typed size, else the standard density of the part's largest extent; the
 *  proving mesh is 0.6 of it. Null before either is known. */
export function meshSizes(setup: Pick<Setup, 'meshSizeMm'>, extent: number | null): { coarse: number; fine: number } | null {
  const typed = Number(setup.meshSizeMm)
  const coarse = setup.meshSizeMm.trim() !== '' && typed > 0 ? typed : extent ? extent / DENSITY[2].divisor : null
  return coarse === null ? null : { coarse, fine: coarse * 0.6 }
}

/** A new finer-here region's size: 0.4 of the proving mesh, or 1 mm. */
export function localSizeFor(sizes: { fine: number } | null): string {
  return sizes ? (Math.round(sizes.fine * 0.4 * 100) / 100).toString() : '1'
}

/** The kernel's mesh settings for a set-up ('' fields left to their
 *  defaults), or null with the reason when one is not valid. */
export function meshControlOf(setup: Setup): { control: MeshControl } | { error: string } {
  const pos = (s: string) => (s.trim() === '' ? undefined : Number(s))
  const size = pos(setup.meshSizeMm)
  if (size !== undefined && !(size > 0)) return { error: 'The element size must be above 0 mm' }
  const curve = pos(setup.curveElements)
  if (curve !== undefined && !(Number.isInteger(curve) && curve >= 0)) return { error: 'Elements around a circle must be a whole number' }
  const local: { faces: number[]; size_mm: number }[] = []
  for (const l of setup.local) {
    if (l.faces.length === 0) continue
    const s = Number(l.sizeMm)
    if (!(s > 0)) return { error: 'Every finer-here size must be above 0 mm' }
    local.push({ faces: [...l.faces], size_mm: s })
  }
  const levels = pos(setup.maxRefinements)
  const budget = pos(setup.nodeBudget)
  return {
    control: {
      ...(size !== undefined ? { size_mm: size } : {}),
      ...(curve !== undefined ? { curve_elements: curve } : {}),
      local,
      refine_at_peak: setup.refineAtPeak,
      ...(levels !== undefined ? { max_refinements: levels } : {}),
      ...(budget !== undefined ? { node_budget: budget } : {}),
    },
  }
}

/** An estimate of the proving mesh's nodes at element size `size`, scaled
 *  from a mesh actually made at `from` (nodes go with the cube of 1/size). */
export function estimateNodes(made: MeshStats, size: number): number {
  return Math.round(made.nodes * Math.pow(made.size_mm / size, 3))
}

const AXES: Record<Exclude<LoadDirection, 'into' | 'out' | 'given'>, Vec3> = {
  '+x': [1, 0, 0],
  '-x': [-1, 0, 0],
  '+y': [0, 1, 0],
  '-y': [0, -1, 0],
  '+z': [0, 0, 1],
  '-z': [0, 0, -1],
}

/** A load's total force vector, N, or null when it has no direction. */
export function forceOf(load: LoadEntry): Vec3 | null {
  if (load.direction === 'given') {
    const g = load.given
    return g && Math.hypot(g[0], g[1], g[2]) > 0 ? [g[0], g[1], g[2]] : null
  }
  let d: Vec3
  if (load.direction === 'into' || load.direction === 'out') {
    const n = load.normal
    const len = n ? Math.hypot(n[0], n[1], n[2]) : 0
    if (!n || !(len > 0)) return null
    const s = load.direction === 'into' ? -1 : 1
    d = [(s * n[0]) / len, (s * n[1]) / len, (s * n[2]) / len]
  } else {
    d = AXES[load.direction]
  }
  const f = load.newtons
  return [d[0] * f, d[1] * f, d[2] * f]
}

const num = (s: string): number | null => {
  if (s.trim() === '') return null
  const n = Number(s)
  return Number.isFinite(n) ? n : null
}

/** Why the set-up cannot be run yet, step by step (empty: ready). */
export function setupGaps(setup: Setup): string[] {
  const gaps: string[] = []
  if (setup.supports.length === 0 || setup.supports.every((s) => s.faces.length === 0))
    gaps.push('Say how the part is held: pick the faces that are bolted or fixed')
  if (setup.loads.length === 0) gaps.push('Add a load: pick the faces it acts on')
  for (const l of setup.loads) {
    if (l.faces.length === 0) gaps.push('Pick the faces each load acts on')
    else if (!(l.newtons > 0)) gaps.push('Every load needs a force above 0 N')
    else if (forceOf(l) === null) gaps.push('A load pushing into its faces needs faces with one clear normal')
  }
  const m = setup.material
  const e = num(m.youngs_modulus_mpa)
  const nu = num(m.poisson_ratio)
  if (m.name.trim() === '') gaps.push('Name the material')
  if (e === null || e <= 0) gaps.push("Give the material's Young's modulus (MPa)")
  if (nu === null || nu <= 0 || nu >= 0.5) gaps.push("Give the material's Poisson ratio (between 0 and 0.5)")
  const y = num(m.yield_strength_mpa)
  if (m.yield_strength_mpa.trim() !== '' && (y === null || y <= 0)) gaps.push('The yield strength must be above 0 MPa')
  const sf = num(setup.minSafetyFactor)
  if (sf === null || sf <= 0) gaps.push('Set the safety factor the part must reach')
  const mesh = meshControlOf(setup)
  if ('error' in mesh) gaps.push(mesh.error)
  for (const [v, what] of [[setup.stressPct, 'stress'], [setup.displacementPct, 'movement']] as const) {
    const n = num(v)
    if (v.trim() !== '' && (n === null || n <= 0 || n >= 100)) gaps.push(`The ${what} agreement must be between 0 and 100 %`)
  }
  return [...new Set(gaps)]
}

/** The kernel's `Study` for a complete set-up, or null when it has gaps. */
export function studyOf(setup: Setup): Study | null {
  if (setupGaps(setup).length > 0) return null
  const m = setup.material
  const y = num(m.yield_strength_mpa)
  const mesh = meshControlOf(setup)
  return {
    supports: setup.supports.filter((s) => s.faces.length > 0).map((s) => ({ kind: s.kind, faces: [...s.faces] })),
    loads: setup.loads.map((l) => ({ faces: [...l.faces], force_n: forceOf(l) as Vec3, spread: l.spread })),
    material: {
      name: m.name.trim(),
      youngs_modulus_mpa: Number(m.youngs_modulus_mpa),
      poisson_ratio: Number(m.poisson_ratio),
      ...(y !== null ? { yield_strength_mpa: y } : {}),
      ...(m.source.trim() !== '' ? { source: m.source.trim() } : {}),
      ...(m.yieldBasis ? { yield_basis: m.yieldBasis } : {}),
    },
    goal: { min_safety_factor: Number(setup.minSafetyFactor) },
    mesh: 'control' in mesh ? mesh.control : {},
    accuracy: {
      stress: setup.stressPct.trim() === '' ? 0.05 : Number(setup.stressPct) / 100,
      displacement: setup.displacementPct.trim() === '' ? 0.02 : Number(setup.displacementPct) / 100,
    },
  }
}

/** The set-up a study was run with, as the panel shows it (a study run by
 *  an agent: its loads keep the force vectors it gave). */
export function setupOf(study: Study): Setup {
  const m = study.material
  return {
    supports: study.supports.map((s) => ({ kind: s.kind, faces: [...s.faces] })),
    loads: study.loads.map((l) => ({
      faces: [...l.faces],
      direction: 'given' as const,
      newtons: Math.hypot(l.force_n[0], l.force_n[1], l.force_n[2]),
      spread: l.spread ?? 'even',
      normal: null,
      given: [l.force_n[0], l.force_n[1], l.force_n[2]] as Vec3,
    })),
    material: {
      name: m.name,
      youngs_modulus_mpa: String(m.youngs_modulus_mpa),
      poisson_ratio: String(m.poisson_ratio),
      yield_strength_mpa: m.yield_strength_mpa !== undefined && m.yield_strength_mpa !== null ? String(m.yield_strength_mpa) : '',
      source: m.source ?? '',
      yieldBasis: m.yield_basis ?? null,
    },
    minSafetyFactor: String(study.goal.min_safety_factor),
    meshSizeMm: study.mesh?.size_mm != null ? String(study.mesh.size_mm) : '',
    curveElements: study.mesh?.curve_elements != null ? String(study.mesh.curve_elements) : '',
    local: (study.mesh?.local ?? []).map((l) => ({ faces: [...l.faces], sizeMm: String(l.size_mm) })),
    refineAtPeak: study.mesh?.refine_at_peak ?? true,
    maxRefinements: study.mesh?.max_refinements != null ? String(study.mesh.max_refinements) : '',
    nodeBudget: study.mesh?.node_budget != null ? String(study.mesh.node_budget) : '',
    stressPct: study.accuracy ? String(Math.round(study.accuracy.stress * 1000) / 10) : '',
    displacementPct: study.accuracy ? String(Math.round(study.accuracy.displacement * 1000) / 10) : '',
  }
}

/** The mesh a study will be solved on (the mesh stage). */
export interface MeshPreview {
  coarse: MeshStats
  /** The proving mesh: the stress is read off this one. */
  fine: MeshStats
}

/** The proving mesh's surface as element edges, for a wireframe. */
export interface MeshWire {
  positions: Vec3[]
  edges: [number, number][]
}

export type SimStage = 'mesh' | 'setup' | 'result'

/** A document's current study, whoever drives it (`GET /api/agent/sim/session`). */
export interface SimSession {
  revision: string
  solid: number
  stage: SimStage
  mesh_control: MeshControl
  mesh: MeshPreview | null
  wire: MeshWire | null
  study: Study | null
  report: StaticReport | null
  /** The part changed since: the session describes a shape that is gone. */
  stale: boolean
}

/** The document's current study, or null when none has been started. */
export async function fetchSession(): Promise<SimSession | null> {
  const r = await fetch(`${API_HOST}/api/agent/sim/session`)
  if (!r.ok) return null
  return (await r.json()) as SimSession
}

/** Vertex buffer for the mesh wireframe: one segment per element edge. */
export function wireSegments(wire: MeshWire): Float32Array {
  const out = new Float32Array(wire.edges.length * 6)
  wire.edges.forEach(([a, b], i) => {
    const pa = wire.positions[a]
    const pb = wire.positions[b]
    if (!pa || !pb) return
    out.set(pa, i * 6)
    out.set(pb, i * 6 + 3)
  })
  return out
}
// ─── Running it ─────────────────────────────────────────────────────────

export type SimRun =
  | { kind: 'report'; report: StaticReport }
  /** Changed since it was last verified: verify, then run again. */
  | { kind: 'unverified'; reason: string }
  /** The supports leave the part free to move; the motions in words. */
  | { kind: 'can_move'; reason: string; motions: string[] }
  /** The mesher or solver is not installed on the server. */
  | { kind: 'engine_missing'; reason: string }
  | { kind: 'refused'; reason: string }

/** The route's answer as a `SimRun` (pure; `runStatic` does the fetch). */
export function simRunOf(status: number, body: Record<string, unknown>): SimRun {
  if (status >= 200 && status < 300) return { kind: 'report', report: body as unknown as StaticReport }
  const reason = typeof body.reason === 'string' ? body.reason : `HTTP ${status}`
  switch (body.error) {
    case 'sim_stale_solid':
      return { kind: 'unverified', reason }
    case 'sim_part_can_move':
      return {
        kind: 'can_move',
        reason,
        motions: Array.isArray(body.free_motions) ? body.free_motions.filter((m): m is string => typeof m === 'string') : [],
      }
    case 'sim_engine_missing':
      return { kind: 'engine_missing', reason }
    default:
      return { kind: 'refused', reason }
  }
}

/** Run a static study on a part (by its kernel solid id). */
export async function runStatic(solidId: number, study: Study): Promise<SimRun> {
  const r = await fetch(`${API_HOST}/api/agent/parts/${solidId}/sim/static`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(study),
  })
  const body = (await r.json().catch(() => ({}))) as Record<string, unknown>
  return simRunOf(r.status, body)
}

// ─── Reading the answer ─────────────────────────────────────────────────

export type SimState = 'pass' | 'fix' | 'unknown'

/** The verdict as a headline and a line under it. */
export function verdictView(v: Verdict): { state: SimState; title: string; detail: string } {
  switch (v.verdict) {
    case 'holds':
      return {
        state: 'pass',
        title: `Holds — safety factor ${v.safety_factor.toFixed(1)}`,
        detail: `The goal was ${v.required.toFixed(1)}.`,
      }
    case 'fails':
      return {
        state: 'fix',
        title: `Fails — safety factor ${v.safety_factor.toFixed(2)}`,
        detail: `The goal is ${v.required.toFixed(1)}.`,
      }
    case 'undecided':
      return { state: 'unknown', title: 'No verdict', detail: v.reason }
  }
}

/** Stress colours: blue (low) through cyan, green, yellow to red (high) --
 *  the scale engineers read results in. `t` in [0, 1]. */
export function stressColor(t: number): Vec3 {
  const x = Math.min(1, Math.max(0, Number.isFinite(t) ? t : 0))
  const stops: Vec3[] = [
    [0.13, 0.27, 0.8],
    [0.1, 0.7, 0.85],
    [0.2, 0.75, 0.3],
    [0.95, 0.8, 0.15],
    [0.85, 0.15, 0.12],
  ]
  const s = x * (stops.length - 1)
  const i = Math.min(stops.length - 2, Math.floor(s))
  const f = s - i
  const a = stops[i]
  const b = stops[i + 1]
  return [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

export type FieldShown = 'stress' | 'displacement'

const mag = (d: Vec3) => Math.hypot(d[0], d[1], d[2])

/** The value range a legend shows for a field. */
export function fieldRange(field: SurfaceField, shown: FieldShown): { min: number; max: number; unit: string } {
  if (shown === 'stress') return { min: field.min_von_mises, max: field.max_von_mises, unit: 'MPa' }
  let max = 0
  for (const d of field.displacement) max = Math.max(max, mag(d))
  return { min: 0, max, unit: 'mm' }
}

/** How much to exaggerate the displacement so the shape change can be seen:
 *  the largest movement drawn as 5% of the part's size. 1 when it already
 *  shows, or when nothing moved. */
export function deformScale(field: SurfaceField): number {
  if (field.positions.length === 0) return 1
  const lo: Vec3 = [Infinity, Infinity, Infinity]
  const hi: Vec3 = [-Infinity, -Infinity, -Infinity]
  for (const p of field.positions)
    for (let k = 0; k < 3; k++) {
      lo[k] = Math.min(lo[k], p[k])
      hi[k] = Math.max(hi[k], p[k])
    }
  const size = Math.max(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
  let max = 0
  for (const d of field.displacement) max = Math.max(max, mag(d))
  if (!(max > 0) || !(size > 0)) return 1
  const k = (0.05 * size) / max
  if (k <= 1) return 1
  // A round number, so the label reads like a scale someone chose.
  const p = 10 ** Math.floor(Math.log10(k))
  return [1, 2, 5, 10].map((m) => m * p).filter((v) => v <= k).pop() ?? p
}

/** Vertex buffers for the result mesh: positions (moved by `scale` times
 *  the displacement), per-vertex colours for the shown field, and the
 *  triangle index. Model coordinates. */
export function fieldBuffers(
  field: SurfaceField,
  shown: FieldShown,
  scale: number,
): { positions: Float32Array; colors: Float32Array; index: Uint32Array } {
  const n = field.positions.length
  const positions = new Float32Array(n * 3)
  const colors = new Float32Array(n * 3)
  const { min, max } = fieldRange(field, shown)
  const span = max - min
  for (let i = 0; i < n; i++) {
    const p = field.positions[i]
    const d = field.displacement[i] ?? [0, 0, 0]
    for (let k = 0; k < 3; k++) positions[i * 3 + k] = p[k] + scale * d[k]
    const v = shown === 'stress' ? (field.von_mises[i] ?? 0) : mag(d)
    const c = stressColor(span > 0 ? (v - min) / span : 0)
    colors.set(c, i * 3)
  }
  const index = new Uint32Array(field.triangles.length * 3)
  field.triangles.forEach((t, j) => index.set(t, j * 3))
  return { positions, colors, index }
}

/** A short engine label, interim engines named as such. */
export function engineLabel(e: EngineInfo): string {
  const v = e.version.trim() ? ` ${e.version.trim()}` : ''
  return `${e.name}${v}${e.interim ? ' (interim)' : ''}`
}

// ─── The study as steps ─────────────────────────────────────────────────

/** The steps of a study, in order -- one bar for the person setting it up
 *  by hand and for an agent walking them through it. */
export type StepId = 'part' | 'mesh' | 'supports' | 'loads' | 'material' | 'run'

export const STEPS: { id: StepId; label: string; does: string }[] = [
  { id: 'part', label: 'Part', does: 'Choose the part to check.' },
  { id: 'mesh', label: 'Mesh', does: 'Make the mesh the stress is read from, and look at it on the part.' },
  { id: 'supports', label: 'Supports', does: 'Say how the part is held: choose a kind, then click its faces.' },
  { id: 'loads', label: 'Loads', does: 'Add each force: click its faces, then set its size and direction.' },
  { id: 'material', label: 'Material', does: 'What it is made of, and where the values come from.' },
  { id: 'run', label: 'Run', does: 'Set the safety factor it must reach, then run the study.' },
]

/** The step a study session's stage is at: an agent's mesh is the mesh
 *  step, its set-up awaiting approval is the loads step (supports, loads and
 *  material are shown together), its result is the run step. */
export function stepOfStage(stage: SimStage): StepId {
  return stage === 'mesh' ? 'mesh' : stage === 'setup' ? 'loads' : 'run'
}

/** A load pointing the other way. */
export function flipped(load: LoadEntry): Partial<LoadEntry> {
  const opposite: Record<LoadDirection, LoadDirection> = {
    '+x': '-x', '-x': '+x', '+y': '-y', '-y': '+y', '+z': '-z', '-z': '+z',
    into: 'out', out: 'into', given: 'given',
  }
  if (load.direction === 'given' && load.given)
    return { given: [-load.given[0], -load.given[1], -load.given[2]] }
  return { direction: opposite[load.direction] }
}

/** A stage request's answer: the session, or why not. */
export type StageRun =
  | { kind: 'ok'; session: SimSession }
  | Exclude<SimRun, { kind: 'report' }>

async function postStage(path: string, body: unknown): Promise<StageRun> {
  const r = await fetch(`${API_HOST}${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  const json = (await r.json().catch(() => ({}))) as Record<string, unknown>
  if (r.ok) return { kind: 'ok', session: { ...(json as unknown as SimSession), stale: false } }
  if (r.status === 409) {
    return {
      kind: 'refused',
      reason: 'The study changed since this step was shown (another step was taken, perhaps by the agent). Look again, then go on.',
    }
  }
  const out = simRunOf(r.status, json)
  return out.kind === 'report' ? { kind: 'refused', reason: `HTTP ${r.status}` } : out
}

/** Stage 1: make the study's meshes and show them. */
export function makeMesh(solidId: number, control: MeshControl): Promise<StageRun> {
  return postStage(`/api/agent/parts/${solidId}/sim/static/mesh`, control)
}

/** Stage 2: the set-up, for the mesh shown at `revision`. */
export function submitSetup(solidId: number, revision: string, study: Study): Promise<StageRun> {
  return postStage(`/api/agent/parts/${solidId}/sim/static/setup`, { revision, study })
}

/** Stage 3: run the set-up shown at `revision`. */
export async function runApproved(solidId: number, revision: string): Promise<SimRun> {
  const r = await fetch(`${API_HOST}/api/agent/parts/${solidId}/sim/static`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ revision }),
  })
  const body = (await r.json().catch(() => ({}))) as Record<string, unknown>
  if (r.status === 409)
    return { kind: 'refused', reason: 'The set-up changed since it was shown. Look at it again, then run.' }
  return simRunOf(r.status, body)
}
/** A material from the kernel's library (`GET /api/agent/sim/materials`). */
export interface LibraryMaterial {
  id: string
  name: string
  youngs_modulus_mpa: number
  poisson_ratio: number
  yield_strength_mpa: number
  yield_basis: YieldBasis
  yield_source: string
  stiffness_source: string
}

export async function fetchMaterials(): Promise<LibraryMaterial[]> {
  const r = await fetch(`${API_HOST}/api/agent/sim/materials`)
  if (!r.ok) return []
  const body = (await r.json()) as { materials?: LibraryMaterial[] }
  return body.materials ?? []
}

/** A library material as the panel's entry: every value and its source. */
export function entryOf(m: LibraryMaterial): MaterialEntry {
  return {
    name: m.name,
    youngs_modulus_mpa: String(m.youngs_modulus_mpa),
    poisson_ratio: String(m.poisson_ratio),
    yield_strength_mpa: String(m.yield_strength_mpa),
    source: m.yield_source,
    yieldBasis: m.yield_basis,
  }
}