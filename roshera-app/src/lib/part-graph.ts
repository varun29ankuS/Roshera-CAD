/**
 * The part graph as the Target panel reads it: the wire types of
 * `GET /api/part-graph` (api-server `part_graph.rs::PartGraph`, the kernel
 * types in `geometry-engine/src/part_graph/{target,certify}.rs`) and the
 * words a person reads for them.
 *
 * Serde shapes, as the backend writes them:
 * - `FeatureKind`, `PatternLayout`, `TargetIssue`: internally tagged (`kind`
 *   beside the fields).
 * - `NodeStatus`, `Reference`, `PlacementAxis`, `FaceRole`, `Freedom`:
 *   adjacently tagged (`{kind, value}`; a unit variant is `{kind}` alone).
 *
 * No kernel id reaches the words: the graph's key (a scope and a persistent
 * id) and the as-built solid number are kept off screen. Node ids (T1, T2)
 * are the target's own names and are shown beside the node's name.
 *
 * No runtime imports: the node tests load this file directly.
 */

export type NodeId = string

export interface GraphRef {
  kind: 'part' | 'assembly' | 'drawing' | 'study' | 'mesh'
  key: string
}

export type PlacementAxis =
  | { kind: 'x' }
  | { kind: 'y' }
  | { kind: 'z' }
  | { kind: 'radius' }
  | { kind: 'angle' }
  | { kind: 'along'; value: string }

export type FaceRole =
  | { kind: 'top' }
  | { kind: 'bottom' }
  | { kind: 'side'; value: number }
  | { kind: 'wall' }
  | { kind: 'floor' }
  | { kind: 'rim' }
  | { kind: 'axis' }

export type Reference =
  | { kind: 'frame' }
  | { kind: 'datum'; value: string }
  | { kind: 'node_face'; value: { node: NodeId; role: FaceRole } }

export type PatternLayout =
  | { kind: 'linear'; along: PlacementAxis }
  | { kind: 'circular'; about: Reference }

export type FeatureKind =
  | { kind: 'body'; form: 'prismatic' | 'turned' | 'profile_extruded' }
  | { kind: 'hole'; form: 'simple' | 'counterbore' | 'countersink' | 'tapped'; through: boolean }
  | { kind: 'boss' }
  | { kind: 'fillet' }
  | { kind: 'chamfer' }
  | { kind: 'pocket' }
  | { kind: 'slot' }
  | { kind: 'rib' }
  | { kind: 'cut' }
  | { kind: 'shell' }
  | { kind: 'thread' }
  | { kind: 'pattern'; of: NodeId; layout: PatternLayout }
  | { kind: 'freeform'; description: string; checks: string[] }

/** One acceptance check, measured from the geometry (`target.rs::CheckResult`).
 *  `lower`/`upper`: the limits it is judged against; absent when the
 *  tolerance does not resolve (a fit class outside the ISO 286 tables). */
export interface CheckResult {
  check: string
  nominal: number
  measured: number | null
  within: boolean
  how: string
  lower?: number
  upper?: number
}

/** How a size is bounded (`gdt/model.rs::ToleranceBound`, externally
 *  tagged: the variant's name is the key). */
export type ToleranceBound =
  | { PlusMinus: { plus: number; minus: number } }
  | { Limits: { upper: number; lower: number } }
  | { Fit: { designation: string } }

/** A size with its tolerance (`target.rs::Size`). */
export interface Size {
  tol: { nominal: number; bound: ToleranceBound }
  unit: 'millimetre' | 'degree'
}

/** One positional dimension, as a drawing writes it (`target.rs::PlacementDim`). */
export interface PlacementDim {
  reference: Reference
  axis: PlacementAxis
  value: Size
}

/** Where a node's requirement came from (`target.rs::IntentSource`). */
export type IntentSource =
  | { kind: 'drawing_callout'; value: { sheet: string; callout: string } }
  | { kind: 'design_rationale' }
  | { kind: 'policy_rule'; value: string }
  | { kind: 'human_instruction' }

/** Why a node exists, and where that came from (`target.rs::NodeIntent`). */
export interface NodeIntent {
  text: string
  source: IntentSource
}

export type NodeStatus =
  | { kind: 'planned' }
  | { kind: 'ready' }
  | { kind: 'building' }
  | { kind: 'built' }
  | { kind: 'verified' }
  | { kind: 'deviates'; value: CheckResult[] }
  | { kind: 'failed'; value: string }
  | { kind: 'waived'; value: { by: string; reason: string } }
  | { kind: 'unconfirmed'; value: string }
  | { kind: 'not_measured'; value: string }

/** One node as the graph returns it (`part_graph.rs::NodeView`): the
 *  target's statement of it beside where the build stands. */
export interface NodeView {
  name: string
  kind: FeatureKind
  status: NodeStatus
  checks: CheckResult[]
  depends_on: NodeId[]
  parameters: Record<string, Size>
  placement: PlacementDim[]
  intent: NodeIntent
}

export interface Progress {
  verified: number
  total: number
  building: number
  deviates: number
  failed: number
  waived: number
  ready: NodeId[]
}

export type Freedom =
  | { kind: 'position'; value: PlacementAxis }
  | { kind: 'orientation'; value: string }
  | { kind: 'size'; value: string }
  | { kind: 'extent'; value: string }

export interface NodeFreedom {
  node: NodeId
  free: Freedom[]
}

export type TargetIssue =
  | { kind: 'missing_parameter'; node: NodeId; name: string }
  | { kind: 'missing_tolerance'; node: NodeId; name: string }
  | { kind: 'under_placed'; node: NodeId; free: PlacementAxis[] }
  | { kind: 'missing_relation'; node: NodeId; needs: string }
  | { kind: 'unknown_reference'; node: NodeId; reference: string }
  | { kind: 'unknown_datum'; node: NodeId; label: string }
  | { kind: 'dependency_cycle'; nodes: NodeId[] }
  | { kind: 'freeform_without_checks'; node: NodeId }
  | { kind: 'duplicate_id'; node: NodeId }
  | { kind: 'overconstrained'; node: NodeId; what: string }

export interface TargetCertificate {
  fully_defined: boolean
  dof: number
  freedoms: NodeFreedom[]
  issues: TargetIssue[]
}

/** `GET /api/part-graph` (`part_graph.rs::get_graph`). */
export interface PartGraph {
  graph: GraphRef
  target_hash: string
  approved: boolean
  certificate: TargetCertificate
  nodes: Record<NodeId, NodeView>
  /** Recognised geometry no node accounts for, in words. */
  unplanned: string[]
  /** What must happen before a check can be measured, in words. */
  todo: string[]
  progress: Progress
  complete: boolean
  as_built: { solid: number; part_key: string } | null
  deferred: NodeId[]
  measured: NodeId[]
  graph_hash: string
  /** Every freedom the target leaves, in words ("T2 Bolt hole: its distance along Y is not given"). */
  freedoms: string[]
}

/** `POST /api/part-graph/target/approve`. */
export interface ApproveResult {
  graph: GraphRef
  target_hash: string
  approved: boolean
  by: string
}

/** `POST /api/part-graph/target/waive`. */
export interface WaiveResult {
  graph: GraphRef
  node: NodeId
  waived: boolean
  by: string
}

// ── Words ──────────────────────────────────────────────────────────────

/** A number as a drawing writes it: at most three decimals, no trailing zeros. */
export function num(v: number): string {
  if (!Number.isFinite(v)) return String(v)
  return String(Number(v.toFixed(3)))
}

export function axisWords(a: PlacementAxis): string {
  switch (a.kind) {
    case 'x':
      return 'X'
    case 'y':
      return 'Y'
    case 'z':
      return 'Z'
    case 'radius':
      return 'the radius'
    case 'angle':
      return 'the angle'
    case 'along':
      return a.value
  }
}

function roleWords(r: FaceRole): string {
  return r.kind === 'side' ? `side ${r.value}` : r.kind
}

export function referenceWords(r: Reference): string {
  switch (r.kind) {
    case 'frame':
      return 'the part frame'
    case 'datum':
      return `datum ${r.value}`
    case 'node_face':
      return `${r.value.node} ${roleWords(r.value.role)} face`
  }
}

const HOLE_FORM: Record<string, string> = {
  simple: 'Hole',
  counterbore: 'Counterbored hole',
  countersink: 'Countersunk hole',
  tapped: 'Tapped hole',
}

const BODY_FORM: Record<string, string> = {
  prismatic: 'Block',
  turned: 'Turned bar',
  profile_extruded: 'Extruded profile',
}

/** What a node is, in words: "Hole, through", "Pattern of T2 along X". */
export function kindWords(k: FeatureKind): string {
  switch (k.kind) {
    case 'body':
      return BODY_FORM[k.form] ?? 'Body'
    case 'hole':
      return `${HOLE_FORM[k.form] ?? 'Hole'}, ${k.through ? 'through' : 'blind'}`
    case 'pattern':
      return k.layout.kind === 'linear'
        ? `Pattern of ${k.of} along ${axisWords(k.layout.along)}`
        : `Circular pattern of ${k.of} about ${referenceWords(k.layout.about)}`
    case 'freeform':
      return `Freeform: ${k.description}`
    default:
      return k.kind.charAt(0).toUpperCase() + k.kind.slice(1)
  }
}

/** The person's name in a waiver: the server's user id is `user_<username>` (handlers/auth.rs login). */
export function personWords(by: string): string {
  return by.startsWith('user_') ? by.slice('user_'.length) : by
}

export type Tone = 'good' | 'bad' | 'warn' | 'idle' | 'busy'

/** A status at a glance: its tick and its words. */
export function statusMark(s: NodeStatus): { glyph: string; words: string; tone: Tone } {
  switch (s.kind) {
    case 'verified':
      return { glyph: '✓', words: 'verified', tone: 'good' }
    case 'deviates':
      return { glyph: '✗', words: 'deviates', tone: 'bad' }
    case 'failed':
      return { glyph: '✗', words: `failed: ${s.value}`, tone: 'bad' }
    case 'planned':
      return { glyph: '◌', words: 'not built', tone: 'idle' }
    case 'ready':
      return { glyph: '◌', words: 'not built · ready to build', tone: 'idle' }
    case 'building':
      return { glyph: '◐', words: 'building', tone: 'busy' }
    case 'built':
      return { glyph: '◐', words: 'built, not measured yet', tone: 'busy' }
    case 'waived':
      return {
        glyph: '⊘',
        words: `waived by ${personWords(s.value.by)}: ${s.value.reason}`,
        tone: 'warn',
      }
    case 'unconfirmed':
      return { glyph: '?', words: `unconfirmed: ${s.value}`, tone: 'warn' }
    case 'not_measured':
      return { glyph: '◇', words: `not measured: ${s.value}`, tone: 'warn' }
  }
}

/** One measured check: "✗ diameter 8.2 measured vs 8 nominal, allowed
 *  7.95 to 8.05" -- the band only when the server resolved one. */
export function checkWords(c: CheckResult): string {
  const measured = c.measured === null ? 'not measured' : `${num(c.measured)} measured`
  const band =
    typeof c.lower === 'number' && typeof c.upper === 'number' ? `, allowed ${num(c.lower)} to ${num(c.upper)}` : ''
  return `${c.within ? '✓' : '✗'} ${c.check} ${measured} vs ${num(c.nominal)} nominal${band}`
}

/** A value with its unit, as a drawing writes it: "8 mm", "90°". */
function withUnit(v: string, unit: Size['unit']): string {
  return unit === 'degree' ? `${v}°` : `${v} mm`
}

/** A size as a drawing writes it: "8 ±0.05 mm", "8 +0.1/−0.05 mm",
 *  "7.95 to 8.05 mm", "8 mm H7", "90° ±0.5°". */
export function sizeWords(s: Size): string {
  const n = num(s.tol.nominal)
  const b = s.tol.bound
  const deg = s.unit === 'degree'
  if ('PlusMinus' in b) {
    const { plus, minus } = b.PlusMinus
    const tol = plus === minus ? `±${num(plus)}` : `+${num(plus)}/−${num(minus)}`
    return deg ? `${n}° ${tol}°` : `${n} ${tol} mm`
  }
  if ('Limits' in b) return withUnit(`${num(b.Limits.lower)} to ${num(b.Limits.upper)}`, s.unit)
  return `${withUnit(n, s.unit)} ${b.Fit.designation}`
}

function sourceWords(src: IntentSource): string {
  switch (src.kind) {
    case 'drawing_callout':
      return 'from the drawing'
    case 'design_rationale':
      return 'design reasoning'
    case 'policy_rule':
      return `rule ${src.value}`
    case 'human_instruction':
      return "a person's instruction"
  }
}

/** A node as the target states it, in words: its sizes with their
 *  tolerances, where it is placed, why it is there and who said so, and
 *  the drawing callout it was read from (null when not read from one). */
export function nodeDetailWords(n: NodeView): {
  sizes: string[]
  placement: string[]
  intent: string
  source: string
  callout: string | null
} {
  const src = n.intent.source
  return {
    sizes: Object.entries(n.parameters).map(([name, size]) => `${name.replace(/_/g, ' ')} ${sizeWords(size)}`),
    placement: n.placement.map(
      (p) => `${sizeWords(p.value)} along ${axisWords(p.axis)} from ${referenceWords(p.reference)}`,
    ),
    intent: n.intent.text,
    source: sourceWords(src),
    callout: src.kind === 'drawing_callout' ? `sheet ${src.value.sheet}: ${src.value.callout}` : null,
  }
}

/** "3 of 4 verified", with what else is true of the rest. */
export function progressWords(p: Progress): string {
  const parts = [`${p.verified} of ${p.total} verified`]
  if (p.deviates) parts.push(`${p.deviates} deviate${p.deviates === 1 ? 's' : ''}`)
  if (p.failed) parts.push(`${p.failed} failed`)
  if (p.waived) parts.push(`${p.waived} waived`)
  if (p.building) parts.push(`${p.building} building`)
  return parts.join(' · ')
}

/**
 * The issues the freedoms do not already say, in words. A free size, a free
 * position and a missing relation are listed as freedoms (`freedoms`, from the
 * server, already in words), so only the rest are worded here.
 */
export function issueWords(issues: TargetIssue[], nodes: Record<NodeId, NodeView>): string[] {
  const named = (id: NodeId) => (nodes[id] ? `${id} ${nodes[id].name}` : id)
  const out: string[] = []
  for (const i of issues) {
    switch (i.kind) {
      case 'missing_tolerance':
        out.push(`${named(i.node)}: its ${i.name.replace(/_/g, ' ')} has no tolerance a measurement can be judged against`)
        break
      case 'unknown_reference':
        out.push(`${named(i.node)}: it refers to ${i.reference}, which the target does not declare`)
        break
      case 'unknown_datum':
        out.push(`${named(i.node)}: it refers to datum ${i.label}, which the target does not declare`)
        break
      case 'overconstrained':
        out.push(`${named(i.node)}: ${i.what}`)
        break
      case 'dependency_cycle':
        out.push(`${i.nodes.map(named).join(' and ')} depend on each other in a loop, so none can be built first`)
        break
      case 'freeform_without_checks':
        out.push(`${named(i.node)}: a freeform node with no check can never be verified`)
        break
      case 'duplicate_id':
        out.push(`${i.node} is declared more than once`)
        break
      default:
        break
    }
  }
  return out
}

/** Why "Approve target" is not available, in words; empty when it is. */
export function approveBlockers(g: PartGraph): string[] {
  if (g.certificate.fully_defined) return []
  const words = [...g.freedoms, ...issueWords(g.certificate.issues, g.nodes)]
  if (words.length > 0) return words
  return ['the target is not fully defined']
}

/**
 * What the certificate leaves open, counted by kind: "1 position and 2 sizes
 * still open". A size and an extent (a blind depth, a height) both count as
 * sizes; an orientation is what a node is attached to.
 */
export function freedomCount(g: PartGraph): string {
  const counts = { position: 0, size: 0, attachment: 0 }
  for (const f of g.certificate.freedoms) {
    for (const free of f.free) {
      if (free.kind === 'position') counts.position += 1
      else if (free.kind === 'orientation') counts.attachment += 1
      else counts.size += 1
    }
  }
  const parts = (Object.entries(counts) as [string, number][])
    .filter(([, n]) => n > 0)
    .map(([what, n]) => `${n} ${what}${n === 1 ? '' : 's'}`)
  if (parts.length === 0) return ''
  const list = parts.length === 1 ? parts[0] : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1]}`
  return `${list} still open`
}

/**
 * What changed between two reads of the graph, in words a person reads:
 * "T2 Bolt hole: ◌ not built → ✓ verified". An amendment that voids an
 * approval says so.
 */
export function changeLines(prev: PartGraph | null, now: PartGraph): string[] {
  if (!prev) return []
  const out: string[] = []
  if (prev.approved && !now.approved && prev.target_hash !== now.target_hash) {
    out.push('The target was amended, so its approval no longer counts: review it and approve again')
  } else if (!prev.approved && now.approved) {
    out.push('The target is approved')
  }
  for (const [id, n] of Object.entries(now.nodes)) {
    const before = prev.nodes[id]
    if (!before) {
      out.push(`${id} ${n.name}: added to the target`)
      continue
    }
    if (before.status.kind !== n.status.kind) {
      const a = statusMark(before.status)
      const b = statusMark(n.status)
      out.push(`${id} ${n.name}: ${a.glyph} ${a.words} → ${b.glyph} ${b.words}`)
    }
  }
  for (const id of Object.keys(prev.nodes)) {
    if (!now.nodes[id]) out.push(`${id} ${prev.nodes[id].name}: no longer in the target`)
  }
  for (const u of now.unplanned) {
    if (!prev.unplanned.includes(u)) out.push(`New geometry outside the target: ${u}`)
  }
  return out
}

/** The nodes in the target's own order (T1, T2, ..., T10), not text order. */
export function orderedNodes(nodes: Record<NodeId, NodeView>): [NodeId, NodeView][] {
  return Object.entries(nodes).sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))
}
