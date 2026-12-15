/**
 * The Assembly workspace's tools, as the ribbon and the Assembly card share
 * them (Varun 2026-12-15: "no ribbons for assembly / drawing / simulation /
 * DFM?"):
 *
 *  - the mate tools and the exact kind each sends to `POST
 *    /api/assembly/{id}/mate` (`DocMateKind`, externally tagged: a unit kind
 *    is a string; Distance in mm, Angle in RADIANS; a coupling names the
 *    mates it couples);
 *  - the steps of adding one: a face on one part, a face on another, then
 *    the kind (from the card's +), a value, or the coupled mates;
 *  - the one placed part Move and Rotate act on (`PATCH
 *    /api/assembly/{id}/instance/{iid}`); the first part placed is the
 *    ground, as the solver takes it, and is never moved by hand;
 *  - the motions a joint can be driven by (`POST /api/assembly/{id}/drag`).
 *
 * Cam, Path and Symmetric are typed in the kernel but not enforced by its
 * solver (assembly-engine types.rs, the refuse set): they are not tools here.
 *
 * Dependency free (`test/assembly-tools.test.mjs`).
 */

import type { MateKind, MateListing } from './assembly-doc.ts'

/** The scene id an instance is drawn under (never a part's own id). */
export const INSTANCE_PREFIX = 'asmi:'

export type MateToolId =
  | 'fastened'
  | 'revolute'
  | 'slider'
  | 'cylindrical'
  | 'planar'
  | 'ball'
  | 'pin-slot'
  | 'distance'
  | 'angle'
  | 'parallel'
  | 'tangent'
  | 'gear'
  | 'rack-pinion'
  | 'screw'

/** A value a mate kind takes: what the field asks, its unit, a first value,
 *  and the rule it must meet. */
interface MateValue {
  /** The words of the field ("Distance"), also used in a refusal. */
  label: string
  unit: string
  initial: string
  /** null when the value is fine, else why not. */
  check: (n: number) => string | null
}

export interface MateTool {
  id: MateToolId
  label: string
  /** What it does to the two parts, in a person's words. */
  hint: string
  value?: MateValue
  /** For a coupling: per mate it couples, the kinds it may be. */
  couples?: readonly (readonly string[])[]
}

const anyNumber = () => null
const nonZero = (what: string) => (n: number) => (n === 0 ? `The ${what} cannot be zero` : null)
const positive = (what: string) => (n: number) => (n > 0 ? null : `The ${what} must be more than zero`)
const ROTATIONS = ['Revolute', 'Cylindrical'] as const

export const MATE_TOOLS: readonly MateTool[] = [
  { id: 'fastened', label: 'Fastened', hint: 'Locked together: no motion' },
  { id: 'revolute', label: 'Revolute', hint: 'Turns about the axis' },
  { id: 'slider', label: 'Slider', hint: 'Slides along the axis' },
  { id: 'cylindrical', label: 'Cylindrical', hint: 'Turns and slides on the axis' },
  { id: 'planar', label: 'Planar', hint: 'Slides and turns on the face' },
  { id: 'ball', label: 'Ball', hint: 'Turns about a point' },
  { id: 'pin-slot', label: 'Pin in slot', hint: 'The pin turns, and slides along the slot' },
  { id: 'distance', label: 'Distance', hint: 'Holds the second face a set distance from the first', value: { label: 'distance', unit: 'mm', initial: '10', check: anyNumber } },
  { id: 'angle', label: 'Angle', hint: 'Holds the two faces at a set angle', value: { label: 'angle', unit: '°', initial: '90', check: anyNumber } },
  { id: 'parallel', label: 'Parallel', hint: 'Keeps the two faces parallel' },
  { id: 'tangent', label: 'Tangent', hint: 'A round face touching a flat face' },
  {
    id: 'gear',
    label: 'Gear',
    hint: 'Couples two turning joints: one turns the other by the ratio',
    value: { label: 'ratio', unit: '', initial: '2', check: nonZero('ratio') },
    couples: [ROTATIONS, ROTATIONS],
  },
  {
    id: 'rack-pinion',
    label: 'Rack and pinion',
    hint: "Couples the pinion's turning joint to the rack's slider",
    value: { label: 'pinion radius', unit: 'mm', initial: '10', check: positive('pinion radius') },
    couples: [['Revolute'], ['Slider']],
  },
  {
    id: 'screw',
    label: 'Screw',
    hint: 'Couples the turn and the slide of one cylindrical joint: a thread',
    value: { label: 'lead', unit: 'mm per turn', initial: '1.5', check: nonZero('lead') },
    couples: [['Cylindrical']],
  },
]

export function mateTool(id: MateToolId): MateTool {
  const tool = MATE_TOOLS.find((t) => t.id === id)
  if (!tool) throw new Error(`No mate tool ${id}`)
  return tool
}

/** Whether the tool asks for anything after the two faces. */
export function needsInput(id: MateToolId): boolean {
  const tool = mateTool(id)
  return tool.value !== undefined || (tool.couples?.length ?? 0) > 0
}

/** A typed number, or null when the text is not one. */
function numberOf(text: string | undefined): number | null {
  const t = (text ?? '').trim()
  if (t === '') return null
  const n = Number(t)
  return Number.isFinite(n) ? n : null
}

/** The kind the kernel takes for a tool and its typed value. */
export function mateKindOf(id: MateToolId, valueText?: string): { kind: MateKind } | { error: string } {
  const tool = mateTool(id)
  let value = 0
  if (tool.value) {
    const n = numberOf(valueText)
    if (n === null) return { error: `Type the ${tool.value.label}${tool.value.unit ? ` in ${tool.value.unit}` : ''}` }
    const wrong = tool.value.check(n)
    if (wrong) return { error: wrong }
    value = n
  }
  switch (id) {
    case 'fastened':
      return { kind: 'Fastened' }
    case 'revolute':
      return { kind: { Revolute: { limits: null } } }
    case 'slider':
      return { kind: { Slider: { limits: null } } }
    case 'cylindrical':
      return { kind: { Cylindrical: { rot_limits: null, trans_limits: null } } }
    case 'planar':
      return { kind: 'Planar' }
    case 'ball':
      return { kind: 'Ball' }
    case 'pin-slot':
      return { kind: { PinSlot: { slot_dir_x: true, limits: null } } }
    case 'distance':
      return { kind: { Distance: { value } } }
    case 'angle':
      return { kind: { Angle: { value: (value * Math.PI) / 180 } } }
    case 'parallel':
      return { kind: 'Parallel' }
    case 'tangent':
      return { kind: 'Tangent' }
    case 'gear':
      return { kind: { GearRatio: { ratio: value } } }
    case 'rack-pinion':
      return { kind: { RackPinion: { pinion_radius: value } } }
    case 'screw':
      return { kind: { Screw: { lead: value } } }
  }
}

/** A face picked on a placed part. */
export interface FacePick {
  instanceId: string
  faceId: number
}

/** Where adding a mate is. `tool` null: the card's +, which asks for the
 *  kind after the faces. */
export type MateStep =
  | { step: 'a'; tool: MateToolId | null }
  | { step: 'b'; tool: MateToolId | null; a: FacePick }
  | { step: 'kind'; a: FacePick; b: FacePick }
  | { step: 'value'; tool: MateToolId; a: FacePick; b: FacePick }
  | { step: 'ready'; tool: MateToolId; a: FacePick; b: FacePick }
  | { step: 'busy' }

export const startMate = (tool: MateToolId | null): MateStep => ({ step: 'a', tool })

/** The two faces are picked and the kind is known: ask for what it needs,
 *  or make it. */
const chosen = (tool: MateToolId, a: FacePick, b: FacePick): MateStep =>
  needsInput(tool) ? { step: 'value', tool, a, b } : { step: 'ready', tool, a, b }

/** A face was picked. A second face on the same part is not its partner. */
export function afterPick(step: MateStep, pick: FacePick): MateStep {
  if (step.step === 'a') return { step: 'b', tool: step.tool, a: pick }
  if (step.step === 'b') {
    if (pick.instanceId === step.a.instanceId) return step
    return step.tool ? chosen(step.tool, step.a, pick) : { step: 'kind', a: step.a, b: pick }
  }
  return step
}

/** The kind was chosen (the card's + asks last). */
export function afterKind(step: MateStep, tool: MateToolId): MateStep {
  return step.step === 'kind' ? chosen(tool, step.a, step.b) : step
}

/** A mate's kind name, as the kernel writes it. */
const kindName = (k: MateKind) => (typeof k === 'string' ? k : (Object.keys(k)[0] ?? ''))

/** For a coupling, per mate it couples: the assembly's mates it may be. */
export function coupleChoices(id: MateToolId, mates: readonly MateListing[]): MateListing[][] {
  return (mateTool(id).couples ?? []).map((kinds) => mates.filter((m) => kinds.includes(kindName(m.kind))))
}

/** Why a coupling cannot be added yet (the joints it couples are not in the
 *  assembly), or null. `kinds`: the kind names of the assembly's mates. */
export function couplingRefusal(id: MateToolId, kinds: readonly string[]): string | null {
  switch (id) {
    case 'gear':
      return kinds.filter((k) => (ROTATIONS as readonly string[]).includes(k)).length >= 2 ? null : 'Add two turning joints (Revolute or Cylindrical) first'
    case 'rack-pinion':
      return kinds.includes('Revolute') && kinds.includes('Slider') ? null : "Add the pinion's Revolute joint and the rack's Slider joint first"
    case 'screw':
      return kinds.includes('Cylindrical') ? null : 'Add a Cylindrical joint first: a screw couples its turn and its slide'
    default:
      return null
  }
}

/** The mate route's body for a tool, its value and the mates it couples. */
export function mateRequest(
  id: MateToolId,
  valueText: string,
  couples: readonly (string | null)[],
): { kind: MateKind; couples?: string[] } | { error: string } {
  const out = mateKindOf(id, valueText)
  if ('error' in out) return out
  const slots = mateTool(id).couples ?? []
  if (slots.length === 0) return { kind: out.kind }
  const picked = slots.map((_, i) => couples[i] ?? null)
  if (picked.some((c) => c === null)) return { error: `Choose the ${slots.length === 1 ? 'joint' : 'joints'} it couples` }
  const ids = picked as string[]
  if (new Set(ids).size !== ids.length) return { error: 'Choose two different joints' }
  return { kind: out.kind, couples: ids }
}

/** The one placed part selected in the assembly, or null (none, several,
 *  or a loose part). The first part placed is the ground. */
export function selectedInstance(
  selectedIds: Iterable<string>,
  summary: { instances: readonly { id: string; name: string | null }[] } | null,
): { id: string; name: string; grounded: boolean } | null {
  const ids = [...selectedIds]
  if (!summary || ids.length !== 1 || !ids[0].startsWith(INSTANCE_PREFIX)) return null
  const id = ids[0].slice(INSTANCE_PREFIX.length)
  const index = summary.instances.findIndex((i) => i.id === id)
  if (index < 0) return null
  return { id, name: summary.instances[index].name ?? 'Part', grounded: index === 0 }
}

/** What a selected placed part may do by hand. Clearance and the
 *  certificate are answered for the mates-solved pose (the kernel solves
 *  before it checks), so a part its mates hold is not moved by hand -- the
 *  check would judge a pose that is not on screen:
 *  'ground' never moves; 'held' is held by its mates; 'mated' moves along
 *  what its mates leave free, and is solved again on release; 'free' has no
 *  mates and stays where it is put. */
export type PlacedRole = 'ground' | 'held' | 'mated' | 'free'

export function placedRole(
  inst: { id: string; grounded: boolean } | null,
  mates: readonly MateListing[],
  dof: { instances: readonly { instance_id: string; constrainment: { status: string } }[] } | null,
): PlacedRole | null {
  if (!inst) return null
  if (inst.grounded) return 'ground'
  if (!mates.some((m) => m.a_instance === inst.id || m.b_instance === inst.id)) return 'free'
  const status = dof?.instances.find((i) => i.instance_id === inst.id)?.constrainment.status
  return status === 'fully_constrained' || status === 'over_constrained' ? 'held' : 'mated'
}

export type DriveParam = 'rotation' | 'translation'

export interface DriveChoice {
  mateId: string
  param: DriveParam
}

/** The joints the drive moves, and by what: a Revolute turns, a Slider
 *  slides, a Cylindrical does both (the kernel's joint parameters θ and s). */
export function driveChoices(mates: readonly MateListing[]): DriveChoice[] {
  const params: Record<string, readonly DriveParam[]> = {
    Revolute: ['rotation'],
    Slider: ['translation'],
    Cylindrical: ['rotation', 'translation'],
  }
  return mates.flatMap((m) => (params[kindName(m.kind)] ?? []).map((param) => ({ mateId: m.id, param })))
}

/** The drag route's body: an angle typed in degrees goes as radians, a
 *  slide in mm. */
export function dragRequest(choice: DriveChoice, text: string): { mate_id: string; param: DriveParam; value: number } | { error: string } {
  const n = numberOf(text)
  if (n === null) return { error: choice.param === 'rotation' ? 'Type the angle to turn to, in degrees' : 'Type how far to slide, in mm' }
  return { mate_id: choice.mateId, param: choice.param, value: choice.param === 'rotation' ? (n * Math.PI) / 180 : n }
}
