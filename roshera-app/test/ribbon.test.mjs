// Run: node --experimental-strip-types --test test/ribbon.test.mjs
//
// U1 slice 2b: the ribbon, the workspace rail and the header, generated from
// the command registry. They replace the old left tool rail, the sketch
// bench's rail and the Edit / View / Select menus, which defined every tool a
// second time. Behaviour studied by operating SolidCraft 0.62
// (.scratch-solidcraft/study.md). Varun 2026-12-12: "build icons whereever
// needed", "parity is essential", "it has to feel uncluttered".
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, existsSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { CATALOG } from '../src/lib/commands/catalog.ts'
import { COMMAND_ICONS } from '../src/lib/commands/icons.ts'
import { PART_TABS, SKETCH_TAB, groupCommands, ribbonTabs } from '../src/lib/commands/ribbon.ts'
import { TOOL_ICON_NAMES, UI_ICON_NAMES } from '../src/components/ui/icon-manifest.ts'

const here = dirname(fileURLToPath(import.meta.url))
const src = join(here, '..', 'src')
const read = (...p) => readFileSync(join(src, ...p), 'utf8').replace(/\r\n/g, '\n')

test('every command has an icon from the rendered set, rendered at every size', () => {
  for (const c of CATALOG) {
    const ref = COMMAND_ICONS[c.id]
    assert.ok(ref, `${c.id} has an icon`)
    if ('sketch' in ref) {
      assert.match(read('components', 'sketch', 'sketch-icons.tsx'), new RegExp(`export const ${ref.sketch} =`), `${c.id}: ${ref.sketch}`)
      continue
    }
    if ('flat' in ref || 'solid' in ref) continue // drawn glyphs: the next test
    const [family, name, names] = 'tool' in ref ? ['tools', ref.tool, TOOL_ICON_NAMES] : ['ui', ref.ui, UI_ICON_NAMES]
    assert.ok(names.includes(name), `${c.id}: ${name} is in the set`)
    for (const px of [16, 24, 32, 48, 64]) {
      assert.ok(existsSync(join(here, '..', 'public', 'icons', family, `${name}-${px}.png`)), `${name}-${px}.png`)
    }
  }
})

test('the sketch tools draw flat and the part tools as small solids, each a glyph that exists', async () => {
  // Varun 2026-12-14: "circle should look like circle, arc should look like
  // arc"; "what about 3d icons? for modelling the solid"; "put the icons in".
  const { SKETCH_GLYPHS } = await import('../src/lib/sketch-glyphs.ts')
  const { MODEL_GLYPHS } = await import('../src/lib/model-glyphs.ts')
  for (const c of CATALOG.filter((c) => /^sketch\.(draw|modify|constrain)\./.test(c.id) || ['sketch.offset', 'sketch.linear-pattern', 'sketch.dimension', 'sketch.fix'].includes(c.id))) {
    const ref = COMMAND_ICONS[c.id]
    assert.ok('flat' in ref, `${c.id} draws flat`)
    assert.ok(SKETCH_GLYPHS[ref.flat]?.length > 0, `${c.id}: ${ref.flat} is drawn`)
  }
  for (const id of ['model.extrude', 'create.box', 'model.fillet', 'model.chamfer', 'model.shell', 'boolean.union', 'boolean.subtract', 'pattern.mirror', 'inspect.section', 'pick.face']) {
    const ref = COMMAND_ICONS[id]
    assert.ok('solid' in ref, `${id} is a small solid`)
    assert.ok(MODEL_GLYPHS[ref.solid]?.length > 0, `${id}: drawn`)
  }
  // Every tool on the Solid tab shows a solid.
  for (const g of PART_TABS.find((t) => t.id === 'solid').groups) for (const id of g.shown) assert.ok('solid' in COMMAND_ICONS[id], `${id} on the Solid tab`)
})

const ALL_TABS = [...PART_TABS, SKETCH_TAB]

test('every ribbon tool is a registry command; no tab or group is empty', () => {
  const ids = new Set(CATALOG.map((c) => c.id))
  for (const tab of ALL_TABS) {
    assert.ok(tab.groups.length > 0, `${tab.label} holds groups`)
    for (const g of tab.groups) {
      assert.ok(g.shown.length > 0 && groupCommands(g).length > 0, `${tab.label} > ${g.label} holds tools`)
      for (const id of groupCommands(g)) assert.ok(ids.has(id), `${tab.label} > ${g.label}: ${id}`)
    }
  }
})

test("a group's buttons are a few of its menu's commands, and its menu lists each once", () => {
  for (const tab of ALL_TABS) {
    for (const g of tab.groups) {
      const all = groupCommands(g)
      assert.equal(new Set(all).size, all.length, `${g.label}: a command listed twice`)
      for (const id of g.shown) assert.ok(all.includes(id), `${tab.label} > ${g.label}: button ${id} is in its menu`)
      // Uncluttered: no group shows more than four buttons.
      assert.ok(g.shown.length <= 4, `${tab.label} > ${g.label} shows ${g.shown.length} buttons`)
    }
  }
})

test("every model tool and every sketch tool is on the ribbon somewhere", () => {
  const onPart = new Set(PART_TABS.flatMap((t) => t.groups.flatMap(groupCommands)))
  for (const id of CATALOG.map((c) => c.id).filter((id) => /^(model|create|boolean|pattern|inspect)\./.test(id))) {
    assert.ok(onPart.has(id), `${id} is on a Part tab`)
  }
  const onSketch = new Set(SKETCH_TAB.groups.flatMap(groupCommands))
  const reachedOtherwise = new Set(['sketch.end-chain', 'sketch.escape']) // Enter and Esc
  for (const id of CATALOG.map((c) => c.id).filter((id) => id.startsWith('sketch.') && id !== 'sketch.new')) {
    assert.ok(onSketch.has(id) || reachedOtherwise.has(id), `${id} is on the Sketch tab`)
  }
})

test('the Solid tab is Sketch, Create, Modify, Combine, Arrange; a sketch has its own tab, ending in Exit', () => {
  assert.deepEqual(PART_TABS[0].groups.map((g) => g.label), ['Sketch', 'Create', 'Modify', 'Combine', 'Arrange'])
  assert.deepEqual(ribbonTabs('sketch').map((t) => t.id), ['sketch'])
  assert.deepEqual(ribbonTabs('part').map((t) => t.id), ['solid', 'inspect', 'view'])
  const exit = SKETCH_TAB.groups.at(-1)
  assert.equal(exit.label, 'Exit')
  assert.deepEqual([...exit.shown], ['sketch.finish', 'sketch.cancel'])
  assert.equal(SKETCH_TAB.contextual, true)
})

test('the ribbon, the rail and the header run registry commands only; the old rail is gone', () => {
  assert.equal(existsSync(join(src, 'components', 'layout', 'ToolBar.tsx')), false)
  assert.equal(existsSync(join(src, 'components', 'sketch', 'SketchBenchRail.tsx')), false)
  const ribbon = read('components', 'layout', 'Ribbon.tsx')
  assert.equal(ribbon.match(/onClick=\{\(\) => void runCommand\(id\)\}/g)?.length, 2, 'the buttons and the menu rows run the command')
  assert.doesNotMatch(ribbon, /[^-]disabled=\{/, 'no native disabled: it would drop the reason')
  assert.match(ribbon, /aria-disabled=\{reason !== null \|\| undefined\}/, 'an unavailable tool says why, not a native disabled')
  assert.match(read('components', 'layout', 'WorkspaceRail.tsx'), /runCommand\(id\)/)
  const bar = read('components', 'layout', 'TopBar.tsx')
  const menus = bar.slice(bar.indexOf('<Menubar '), bar.indexOf('</Menubar>'))
  assert.doesNotMatch(menus, /onClick=/, 'every menu item is a CommandMenuItem')
  assert.match(bar, /runCommand\(id\)/, 'undo and redo are the registry commands')
})

test('Import STEP is its own File item, before Export', () => {
  const bar = read('components', 'layout', 'TopBar.tsx')
  const imp = bar.indexOf('<CommandMenuItem id="file.import-step" />')
  assert.ok(imp > 0)
  assert.ok(imp < bar.indexOf('<MenubarSubTrigger>Export</MenubarSubTrigger>'))
})

test("a group's menu is a menu (Escape closes it); the ribbon goes with the Part workspace", () => {
  // The old rail's flyout stayed open after Escape and over the Drawing
  // workspace (2026-11-19).
  assert.match(read('components', 'layout', 'Ribbon.tsx'), /<DropdownMenu[ >]/)
  assert.match(read('App.tsx'), /\{docMode === 'part' && <Ribbon \/>\}/)
})

// Varun 2026-12-14: "ours feels laggy". Each sketch click changed the app
// state several times, and every ribbon button and every CLOSED group menu's
// rows were rebuilt each time: about 160 ms of a rectangle's 330 ms blocked.
test('a closed group menu builds no rows, and a button redraws only when its own answer changes', () => {
  const ribbon = read('components', 'layout', 'Ribbon.tsx')
  assert.match(ribbon, /\{open && <GroupMenuItems group=\{group\} \/>\}/, 'rows only while open')
  assert.match(ribbon, /const GroupMenu = memo\(/, 'the menu itself is not redrawn with the ribbon')
  assert.match(ribbon, /const ToolButton = memo\(function ToolButton\(\{ id, reason, pressed \}/, 'a button takes its answer, not the whole state')
})

