// Run: node --experimental-strip-types --test test/assembly-tools.test.mjs
//
// The Assembly workspace's tools on the ribbon (Varun 2026-12-15: "no ribbons
// for assembly / drawing / simulation / DFM?"). What the ribbon and the
// Assembly card share, as pure logic: the mate tools and the exact body the
// kernel's `POST /api/assembly/{id}/mate` takes (`DocMateKind`, externally
// tagged: a unit kind is a string, Angle in RADIANS, couplings name the mates
// they couple), the steps of adding one (a face on each part, then a value or
// the coupled mates where the kind needs them), which placed part is selected
// for Move and Rotate (`PATCH /api/assembly/{id}/instance/{iid}`), and what a
// joint can be driven by (`POST /api/assembly/{id}/drag`).
import { test } from 'node:test'
import assert from 'node:assert/strict'

const {
  MATE_TOOLS,
  mateKindOf,
  startMate,
  afterPick,
  afterKind,
  coupleChoices,
  mateRequest,
  selectedInstance,
  driveChoices,
  dragRequest,
} = await import('../src/lib/assembly-tools.ts')

const A = { instanceId: 'i1', faceId: 4 }
const B = { instanceId: 'i2', faceId: 9 }

test("each mate tool sends the kernel's own kind, as DocMateKind reads it", () => {
  const kind = (id, text) => mateKindOf(id, text).kind
  assert.equal(kind('fastened'), 'Fastened')
  assert.deepEqual(kind('revolute'), { Revolute: { limits: null } })
  assert.deepEqual(kind('slider'), { Slider: { limits: null } })
  assert.deepEqual(kind('cylindrical'), { Cylindrical: { rot_limits: null, trans_limits: null } })
  assert.equal(kind('planar'), 'Planar')
  assert.equal(kind('ball'), 'Ball')
  assert.deepEqual(kind('pin-slot'), { PinSlot: { slot_dir_x: true, limits: null } })
  assert.equal(kind('parallel'), 'Parallel')
  // DocMateKind::Tangent is a unit kind (the radius comes from the connector).
  assert.equal(kind('tangent'), 'Tangent')
  assert.deepEqual(kind('distance', '12.5'), { Distance: { value: 12.5 } })
  assert.deepEqual(kind('distance', '-3'), { Distance: { value: -3 } }, 'a distance is signed: which side of face A')
  // Typed in degrees, sent in radians (Angle.value is radians).
  assert.ok(Math.abs(kind('angle', '90').Angle.value - Math.PI / 2) < 1e-12)
  assert.deepEqual(kind('gear', '2'), { GearRatio: { ratio: 2 } })
  assert.deepEqual(kind('rack-pinion', '15'), { RackPinion: { pinion_radius: 15 } })
  assert.deepEqual(kind('screw', '1.5'), { Screw: { lead: 1.5 } })
})

test('a value the kernel cannot take is refused in words, before anything is sent', () => {
  assert.match(mateKindOf('distance', 'ten').error, /^Type the distance/)
  assert.match(mateKindOf('distance', '').error, /^Type the distance/)
  assert.match(mateKindOf('gear', '0').error, /ratio/i)
  assert.match(mateKindOf('rack-pinion', '-4').error, /radius/i)
  assert.match(mateKindOf('screw', '0').error, /lead/i)
})

test('every mate tool is a kind the kernel enforces; the refused kinds are not offered as tools', () => {
  const names = MATE_TOOLS.map((t) => t.id)
  assert.equal(new Set(names).size, names.length)
  for (const refused of ['cam', 'path', 'symmetric']) assert.ok(!names.includes(refused), refused)
  for (const t of MATE_TOOLS) assert.ok(t.label && t.hint, t.id)
})

test('adding a mate: a face on one part, a face on another, then the value where the kind needs one', () => {
  let s = startMate('revolute')
  assert.deepEqual(s, { step: 'a', tool: 'revolute' })
  s = afterPick(s, A)
  assert.deepEqual(s, { step: 'b', tool: 'revolute', a: A })
  // A second face on the SAME part is not its partner: still waiting.
  assert.deepEqual(afterPick(s, { instanceId: 'i1', faceId: 7 }), s)
  assert.deepEqual(afterPick(s, B), { step: 'ready', tool: 'revolute', a: A, b: B })
  // Distance needs its value first.
  assert.deepEqual(afterPick(afterPick(startMate('distance'), A), B), { step: 'value', tool: 'distance', a: A, b: B })
  // The Assembly card's + starts with no kind: it is asked for last.
  const open = afterPick(afterPick(startMate(null), A), B)
  assert.deepEqual(open, { step: 'kind', a: A, b: B })
  assert.deepEqual(afterKind(open, 'ball'), { step: 'ready', tool: 'ball', a: A, b: B })
  assert.deepEqual(afterKind(open, 'gear'), { step: 'value', tool: 'gear', a: A, b: B })
  // A pick while it is being made changes nothing.
  assert.deepEqual(afterPick({ step: 'busy' }, A), { step: 'busy' })
})

const mates = [
  { id: 'm1', kind: { Revolute: { limits: null } }, a_instance: 'i1', b_instance: 'i2', a_connector: 'c1', b_connector: 'c2' },
  { id: 'm2', kind: { Cylindrical: { rot_limits: null, trans_limits: null } }, a_instance: 'i1', b_instance: 'i3', a_connector: 'c3', b_connector: 'c4' },
  { id: 'm3', kind: { Slider: { limits: null } }, a_instance: 'i1', b_instance: 'i4', a_connector: 'c5', b_connector: 'c6' },
  { id: 'm4', kind: 'Fastened', a_instance: 'i1', b_instance: 'i5', a_connector: 'c7', b_connector: 'c8' },
]

test('a coupling offers only the mates the kernel can couple', () => {
  const ids = (slots) => slots.map((slot) => slot.map((m) => m.id))
  // Gear: two rotations (Revolute or Cylindrical).
  assert.deepEqual(ids(coupleChoices('gear', mates)), [['m1', 'm2'], ['m1', 'm2']])
  // Rack and pinion: the pinion's Revolute, then the rack's Slider.
  assert.deepEqual(ids(coupleChoices('rack-pinion', mates)), [['m1'], ['m3']])
  // Screw: the two motions of ONE Cylindrical.
  assert.deepEqual(ids(coupleChoices('screw', mates)), [['m2']])
  assert.deepEqual(coupleChoices('revolute', mates), [])
})

test('the request names the coupled mates; a missing or repeated one is refused', () => {
  assert.deepEqual(mateRequest('gear', '2', ['m1', 'm2']), { kind: { GearRatio: { ratio: 2 } }, couples: ['m1', 'm2'] })
  assert.deepEqual(mateRequest('screw', '1.5', ['m2']), { kind: { Screw: { lead: 1.5 } }, couples: ['m2'] })
  assert.match(mateRequest('gear', '2', ['m1', null]).error, /^Choose/)
  assert.match(mateRequest('gear', '2', ['m1', 'm1']).error, /two different/)
  assert.deepEqual(mateRequest('revolute', '', []), { kind: { Revolute: { limits: null } } })
  assert.match(mateRequest('angle', 'x', []).error, /^Type the angle/)
})

const summary = {
  instances: [
    { id: 'i1', name: 'Base', part_id: 'p1' },
    { id: 'i2', name: 'Arm', part_id: 'p2' },
  ],
}

test('Move and Rotate act on one placed part; the first is grounded and never moves', () => {
  assert.deepEqual(selectedInstance(['asmi:i2'], summary), { id: 'i2', name: 'Arm', grounded: false })
  assert.deepEqual(selectedInstance(new Set(['asmi:i1']), summary), { id: 'i1', name: 'Base', grounded: true })
  assert.equal(selectedInstance(['asmi:i1', 'asmi:i2'], summary), null, 'two selected: which one?')
  assert.equal(selectedInstance(['p2'], summary), null, 'a loose part is not a placed part')
  assert.equal(selectedInstance(['asmi:gone'], summary), null)
  assert.equal(selectedInstance(['asmi:i2'], null), null)
})

test('a joint is driven by the motion it leaves free; the value is typed in degrees or mm', () => {
  assert.deepEqual(
    driveChoices(mates).map((c) => [c.mateId, c.param]),
    [['m1', 'rotation'], ['m2', 'rotation'], ['m2', 'translation'], ['m3', 'translation']],
  )
  const turn = dragRequest({ mateId: 'm1', param: 'rotation' }, '90')
  assert.equal(turn.mate_id, 'm1')
  assert.equal(turn.param, 'rotation')
  assert.ok(Math.abs(turn.value - Math.PI / 2) < 1e-12, 'degrees in, radians out')
  assert.deepEqual(dragRequest({ mateId: 'm3', param: 'translation' }, '-4.5'), { mate_id: 'm3', param: 'translation', value: -4.5 })
  assert.match(dragRequest({ mateId: 'm3', param: 'translation' }, 'far').error, /^Type how far/)
  assert.match(dragRequest({ mateId: 'm1', param: 'rotation' }, '').error, /^Type the angle/)
})

test('a coupling waits until the joints it couples exist, and says which', async () => {
  const { couplingRefusal } = await import('../src/lib/assembly-tools.ts')
  assert.equal(couplingRefusal('revolute', []), null, 'a joint needs no other joint')
  assert.match(couplingRefusal('gear', ['Revolute']), /^Add two turning joints/)
  assert.equal(couplingRefusal('gear', ['Revolute', 'Cylindrical']), null)
  assert.match(couplingRefusal('rack-pinion', ['Revolute', 'Revolute']), /Slider/)
  assert.equal(couplingRefusal('rack-pinion', ['Revolute', 'Slider']), null)
  assert.match(couplingRefusal('screw', ['Revolute']), /Cylindrical/)
  assert.equal(couplingRefusal('screw', ['Fastened', 'Cylindrical']), null)
})

// Clearance and the certificate are answered for the MATES-SOLVED pose
// (assembly_mates.rs interference_core solves first): a part its mates hold
// is not moved by hand -- the check would judge a pose that is not on screen.
test('a placed part its mates hold in place is not moved by hand; a free or unmated one is', async () => {
  const { placedRole } = await import('../src/lib/assembly-tools.ts')
  const mates = [{ id: 'm1', kind: 'Fastened', a_instance: 'i1', b_instance: 'i2', a_connector: 'c1', b_connector: 'c2' }]
  const dof = (status) => ({ instances: [{ instance_id: 'i2', constrainment: { status } }] })
  const arm = { id: 'i2', name: 'Arm', grounded: false }
  assert.equal(placedRole(null, mates, dof('fully_constrained')), null)
  assert.equal(placedRole({ id: 'i1', name: 'Base', grounded: true }, mates, null), 'ground')
  assert.equal(placedRole(arm, mates, dof('fully_constrained')), 'held')
  assert.equal(placedRole(arm, mates, dof('over_constrained')), 'held')
  assert.equal(placedRole(arm, mates, dof('mobile')), 'mated', 'free to move along what its mates leave')
  assert.equal(placedRole(arm, [], dof('fully_constrained')), 'free', 'no mates: placed by hand only')
  assert.equal(placedRole(arm, mates, null), 'mated', 'mates not yet solved: moved, then solved')
})
