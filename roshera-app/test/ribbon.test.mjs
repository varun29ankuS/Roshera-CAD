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
import { ASSEMBLY_TABS, DFM_TABS, DRAWING_TABS, PART_TABS, RIBBON_LABEL, SIMULATE_TABS, SKETCH_TAB, groupCommands, ribbonTabs } from '../src/lib/commands/ribbon.ts'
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
    if ('flat' in ref || 'solid' in ref || 'glyph' in ref) continue // drawn glyphs: the next tests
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
  const { TOOL_GLYPHS } = await import('../src/lib/tool-glyphs.ts')
  for (const c of CATALOG.filter((c) => /^sketch\.(draw|modify|constrain)\./.test(c.id) || ['sketch.offset', 'sketch.linear-pattern', 'sketch.dimension', 'sketch.fix'].includes(c.id))) {
    const ref = COMMAND_ICONS[c.id]
    // The bench's own tools draw from the sketch set; the tools added to
    // make the Sketch tab whole draw from the tool set, in the same flat
    // language (2026-12-14).
    assert.ok('flat' in ref || 'glyph' in ref, `${c.id} draws flat`)
    const drawn = 'flat' in ref ? SKETCH_GLYPHS[ref.flat] : TOOL_GLYPHS[ref.glyph]
    assert.ok(drawn?.length > 0, `${c.id} is drawn`)
  }
  for (const id of ['model.extrude', 'create.box', 'model.fillet', 'model.chamfer', 'model.shell', 'boolean.union', 'boolean.subtract', 'pattern.mirror', 'inspect.section', 'pick.face']) {
    const ref = COMMAND_ICONS[id]
    assert.ok('solid' in ref, `${id} is a small solid`)
    assert.ok(MODEL_GLYPHS[ref.solid]?.length > 0, `${id}: drawn`)
  }
  // Every tool on the Solid tab is drawn by us (a small solid, or one of the
  // tool glyphs added with the whole ribbon), never a rendered bitmap.
  for (const g of PART_TABS.find((t) => t.id === 'solid').groups) for (const id of g.shown) assert.ok('solid' in COMMAND_ICONS[id] || 'glyph' in COMMAND_ICONS[id], `${id} on the Solid tab`)
})

const ALL_TABS = [...PART_TABS, SKETCH_TAB, ...DRAWING_TABS, ...ASSEMBLY_TABS, ...SIMULATE_TABS, ...DFM_TABS]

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
      // Varun 2026-12-14, "the number of tools are too less right now": a
      // group shows SolidCraft's buttons and its next most used, up to eight.
      assert.ok(g.shown.length <= 8, `${tab.label} > ${g.label} shows ${g.shown.length} buttons`)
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

test("the Solid tab is SolidCraft's Model tab (with our Combine); a sketch has its own tab, ending in Exit", () => {
  assert.deepEqual(PART_TABS[0].groups.map((g) => g.label), ['Sketch', 'Create', 'Modify', 'Combine', 'Arrange', 'Configure', 'Construct'])
  assert.deepEqual(ribbonTabs('sketch').map((t) => t.id), ['sketch'])
  assert.deepEqual(ribbonTabs('part').map((t) => t.id), ['solid', 'surface', 'insert', 'inspect', 'annotate', 'manage', 'view', 'sheet-metal', 'weldments'])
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

test("a group's menu is a menu (Escape closes it); every workspace has the ribbon, with its own tabs", () => {
  // The old rail's flyout stayed open after Escape and over the Drawing
  // workspace (2026-11-19): it was the Part rail, shown everywhere. The
  // ribbon is a menu that Escape closes, and its tabs follow the workspace:
  // since 2026-12-15 the Drawing workspace has its own (DRAWING_TABS; Varun:
  // "even in drawing ... there are no annotate tools, no measuring tools"),
  // and so, since the same day, do Assembly, Simulate and DFM (Varun: "no
  // ribbons for assembly / drawing / simulation / DFM?"). With a tab set for
  // every workspace, the ribbon is shown in all of them: no workspace is left
  // with the Part ribbon or none.
  assert.match(read('components', 'layout', 'Ribbon.tsx'), /<DropdownMenu[ >]/)
  const app = read('App.tsx')
  assert.match(app, /\n\s*<Ribbon \/>\n/, 'the ribbon is in every workspace')
  assert.doesNotMatch(app, /&& <Ribbon \/>/, 'no workspace is left without it')
  assert.deepEqual(ribbonTabs('drawing').map((t) => t.id), DRAWING_TABS.map((t) => t.id))
  assert.deepEqual(ribbonTabs('assembly').map((t) => t.id), ASSEMBLY_TABS.map((t) => t.id))
  assert.deepEqual(ribbonTabs('simulate').map((t) => t.id), SIMULATE_TABS.map((t) => t.id))
  assert.deepEqual(ribbonTabs('dfm').map((t) => t.id), DFM_TABS.map((t) => t.id))
})

// Varun 2026-12-14: "ours feels laggy". Each sketch click changed the app
// state several times, and every ribbon button and every CLOSED group menu's
// rows were rebuilt each time: about 160 ms of a rectangle's 330 ms blocked.
test('a closed group menu builds no rows, and a button redraws only when its own answer changes', () => {
  const ribbon = read('components', 'layout', 'Ribbon.tsx')
  assert.match(ribbon, /\{open && <GroupMenuItems group=\{group\} \/>\}/, 'rows only while open')
  assert.match(ribbon, /const GroupMenu = memo\(/, 'the menu itself is not redrawn with the ribbon')
  assert.match(ribbon, /const ToolButton = memo\(function ToolButton\(\{\s*id,\s*reason,\s*pressed,/, 'a button takes its answer, not the whole state')
})


// ── The whole product on the ribbon (Varun 2026-12-14: "put all the icons
// in .. we can connect the icons slowly as we evolve ... this needs to be
// comprehensive on the ui") ─────────────────────────────────────────────────

test("the Part workspace has SolidCraft's tabs, in its order (its Assemble tab is our Assembly workspace)", () => {
  assert.deepEqual(
    PART_TABS.map((t) => t.label),
    ['Solid', 'Surface', 'Insert', 'Inspect', 'Annotate', 'Manage', 'View', 'Sheet Metal', 'Weldments'],
  )
  const groups = (id) => PART_TABS.find((t) => t.id === id).groups.map((g) => g.label)
  assert.deepEqual(groups('surface'), ['Sketch', 'Forms', 'Create', 'Edit', 'Mesh'])
  assert.deepEqual(groups('insert'), ['Files', 'Images', '2D', 'Library', 'Links'])
  assert.deepEqual(groups('inspect'), ['Measure', 'Section', 'Check', 'Surface quality', 'History'])
  assert.deepEqual(groups('annotate'), ['Plane', 'Measure', 'GD&T', 'Notes', 'Markup'])
  assert.deepEqual(groups('manage'), ['Parameters', 'Configurations', 'Materials', 'Rules', 'Design'])
  assert.deepEqual(groups('sheet-metal'), ['Sketch', 'Create', 'Flat', 'Output', 'Rules', 'Configure'])
  assert.deepEqual(groups('weldments'), ['Sketch', 'Create', 'Modify', 'Configure'])
  assert.deepEqual(SKETCH_TAB.groups.map((g) => g.label), ['Create', 'Modify', 'Pattern', 'Constrain', 'Reference', 'Inspect', 'Configure', 'Edit', 'Exit'])
})

test('every command on every tab has an icon that is drawn', async () => {
  const { SKETCH_GLYPHS } = await import('../src/lib/sketch-glyphs.ts')
  const { MODEL_GLYPHS } = await import('../src/lib/model-glyphs.ts')
  const { TOOL_GLYPHS } = await import('../src/lib/tool-glyphs.ts')
  const sketchIcons = read('components', 'sketch', 'sketch-icons.tsx')
  for (const tab of ALL_TABS) {
    for (const g of tab.groups) {
      for (const id of groupCommands(g)) {
        const ref = COMMAND_ICONS[id]
        const where = `${tab.label} > ${g.label}: ${id}`
        assert.ok(ref, `${where} has an icon`)
        if ('flat' in ref) assert.ok(SKETCH_GLYPHS[ref.flat]?.length > 0, where)
        else if ('solid' in ref) assert.ok(MODEL_GLYPHS[ref.solid]?.length > 0, where)
        else if ('glyph' in ref) assert.ok(TOOL_GLYPHS[ref.glyph]?.length > 0, where)
        else if ('sketch' in ref) assert.match(sketchIcons, new RegExp(`export const ${ref.sketch} =`), where)
        else assert.ok(('tool' in ref ? TOOL_ICON_NAMES : UI_ICON_NAMES).includes('tool' in ref ? ref.tool : ref.ui), where)
      }
    }
  }
})

test('a tool glyph is its own drawing: SVG markup whose gradient and clip ids carry its key', async () => {
  const { TOOL_GLYPHS } = await import('../src/lib/tool-glyphs.ts')
  for (const [key, inner] of Object.entries(TOOL_GLYPHS)) {
    assert.ok(inner.length > 40, `${key} is drawn`)
    assert.doesNotMatch(inner, /NaN|undefined/, `${key} has no broken numbers`)
    for (const [, gid] of inner.matchAll(/\bid="([^"]+)"/g)) assert.ok(gid.startsWith(key.replace(/\./g, '-') + '-'), `${key}: id ${gid}`)
  }
})

test('every tool not built yet is greyed with one of the two plain reasons, wherever it applies', async () => {
  const { NOT_BUILT, NOT_YET, ELSEWHERE } = await import('../src/lib/commands/catalog.ts')
  const { availability } = await import('../src/lib/commands/core.ts')
  assert.equal(NOT_YET.ready, 'Not in the app yet -- Roshera can already do this; its panel is coming')
  assert.equal(NOT_YET.missing, 'Not in Roshera yet')
  // A state where every built tool could run: the refusal is the tool's own.
  const bench = { selected: 3, offers: [], onePoint: true, constraintSelected: true, undoable: 1, empty: false, busy: false }
  const ready = (context) => ({ context, selectedParts: 2, parts: 3, facesPicked: 2, toolOpen: true, bench })
  const onRibbon = new Set(ALL_TABS.flatMap((t) => t.groups.flatMap(groupCommands)))
  for (const [id, , why] of NOT_BUILT) {
    const entry = CATALOG.find((c) => c.id === id)
    assert.ok(entry, `${id} is a command`)
    for (const where of entry.where) assert.equal(availability(entry, ready(where)), NOT_YET[why], `${id} in ${where}`)
    assert.ok(onRibbon.has(id), `${id} is on the ribbon`)
  }
  // A tool reached elsewhere says where, never one of the two reasons.
  for (const [id, , place] of ELSEWHERE) {
    const entry = CATALOG.find((c) => c.id === id)
    for (const where of entry.where) assert.equal(availability(entry, ready(where)), place, `${id} in ${where}`)
    assert.ok(!Object.values(NOT_YET).includes(place), id)
    assert.ok(onRibbon.has(id), `${id} is on the ribbon`)
  }
  // ... and running one does nothing: the reason is shown before it would.
  const app = read('lib', 'commands', 'app.ts')
  assert.match(app, /\.\.\.\(Object\.fromEntries\(\[\.\.\.NOT_BUILT, \.\.\.ELSEWHERE\]\.map\(\(\[id\]\) => \[id, neverRuns\]\)\)/)
  assert.match(app, /const neverRuns: Run = \(\) => undefined/)
})

test('no tab and no group is empty, and every SolidCraft face tool is on our face', () => {
  for (const tab of ALL_TABS) {
    assert.ok(tab.groups.length > 0, tab.label)
    for (const g of tab.groups) assert.ok(g.shown.length > 0 && groupCommands(g).length >= g.shown.length, `${tab.label} > ${g.label}`)
  }
  // A short ribbon name is kept only for a button that is on a face.
  const onFace = new Set(ALL_TABS.flatMap((t) => t.groups.flatMap((g) => g.shown)))
  assert.deepEqual(Object.keys(RIBBON_LABEL).filter((id) => !onFace.has(id)), [])
  // SolidCraft's buttons (catalog section 1.3), as our commands.
  const face = (tab, group) => PART_TABS.find((t) => t.id === tab).groups.find((g) => g.label === group).shown
  const sc = {
    'solid/Create': ['model.extrude', 'model.revolve', 'model.hole'],
    'solid/Modify': ['model.fillet', 'model.chamfer', 'model.shell', 'model.press-pull'],
    'solid/Arrange': ['tool.move', 'pattern.mirror', 'pattern.linear'],
    'solid/Configure': ['manage.parameters', 'manage.config-table'],
    'solid/Construct': ['construct.plane', 'construct.axis', 'construct.point'],
    'surface/Forms': ['surface.form', 'surface.form-pipe', 'surface.form-surface'],
    'surface/Create': ['surface.extrude', 'surface.revolve', 'surface.sweep', 'surface.loft'],
    'surface/Edit': ['surface.trim', 'surface.untrim', 'surface.extend', 'surface.stitch'],
    'surface/Mesh': ['surface.reduce-mesh', 'surface.convert-mesh'],
    'insert/Files': ['file.import-step', 'insert.mesh', 'insert.point-cloud'],
    'insert/Library': ['insert.fastener', 'insert.standard-parts', 'insert.part-size'],
    'inspect/Measure': ['inspect.measure', 'annotate.note', 'inspect.mass'],
    'inspect/Check': ['inspect.interference', 'inspect.draft-analysis', 'inspect.access', 'inspect.check-contact'],
    'inspect/Surface quality': ['inspect.zebra', 'inspect.curvature-map', 'inspect.curvature-comb', 'inspect.isocurve'],
    'inspect/History': ['inspect.play-history', 'inspect.dependents', 'inspect.design'],
    'manage/Materials': ['manage.material', 'manage.appearance'],
    'manage/Design': ['manage.units', 'manage.compute-all'],
    'view/Views': ['view.restore-named', 'view.save-named'],
    'sheet-metal/Create': ['sheet.flange', 'sheet.path-flange', 'sheet.hem', 'sheet.fold'],
    'sheet-metal/Flat': ['sheet.unfold', 'sheet.refold', 'sheet.flat-pattern'],
    'weldments/Create': ['weld.frame-member', 'weld.weld', 'weld.end-cap', 'weld.plate'],
  }
  for (const [where, ids] of Object.entries(sc)) {
    const [tab, group] = where.split('/')
    for (const id of ids) assert.ok(face(tab, group).includes(id), `${where}: ${id} on the face`)
  }
  const sketchFace = (group) => SKETCH_TAB.groups.find((g) => g.label === group).shown
  for (const id of ['sketch.draw.line', 'sketch.draw.rectangle', 'sketch.draw.circle', 'sketch.draw.arc3', 'sketch.draw.xline']) assert.ok(sketchFace('Create').includes(id), id)
  for (const id of ['sketch.modify.trim', 'sketch.offset', 'sketch.modify.fillet']) assert.ok(sketchFace('Modify').includes(id), id)
  for (const id of ['sketch.dimension', 'sketch.constrain.horizontal', 'sketch.constrain.coincident', 'sketch.constrain.tangent', 'sketch.constrain.equal', 'sketch.constrain.parallel', 'sketch.constrain.perpendicular']) {
    assert.ok(sketchFace('Constrain').includes(id), id)
  }
})


// ── The Drawing workspace's ribbon (Varun 2026-12-15: "even in drawing ...
// there are no annotate tools, no measuring tools ... nothing for user to
// measure in drawing, to annotate, to build tables ... this definitely can
// improve") ────────────────────────────────────────────────────────────────

test('the Drawing workspace has its tabs, in order, and its own tab ids', () => {
  assert.deepEqual(DRAWING_TABS.map((t) => t.label), ['Layout', 'Annotate', 'Measure', 'Tables', 'Review'])
  const groups = (label) => DRAWING_TABS.find((t) => t.label === label).groups.map((g) => g.label)
  assert.deepEqual(groups('Layout'), ['Views', 'Arrange', 'Sheet', 'Insert'])
  assert.deepEqual(groups('Annotate'), ['Dimension', 'Edit', 'Notes', 'Symbols', 'Tidy'])
  assert.deepEqual(groups('Measure'), ['Measure', 'Between views'])
  assert.deepEqual(groups('Tables'), ['Assembly', 'Tables'])
  assert.deepEqual(groups('Review'), ['Changes', 'Revision', 'Output'])
  // The ribbon keeps the tab chosen by id across workspaces: no two tabs of
  // any workspace may share an id, or Annotate in one would open Annotate in
  // another (Part's and Drawing's both have an Annotate; Assembly's and
  // DFM's both have a Check(s)).
  const ids = ALL_TABS.map((t) => t.id)
  assert.equal(new Set(ids).size, ids.length, ids.join(', '))
})

test("every Drawing command is on a Drawing tab, applies only there, and is drawn as one of the drawing kit's icons", async () => {
  const { DRAWING_GLYPHS } = await import('../src/lib/drawing-glyphs.ts')
  const onDrawing = new Set(DRAWING_TABS.flatMap((t) => t.groups.flatMap(groupCommands)))
  const drawingIds = CATALOG.map((c) => c.id).filter((id) => id.startsWith('drawing.'))
  assert.ok(drawingIds.length >= 80, `${drawingIds.length} drawing commands`)
  for (const id of drawingIds) {
    assert.ok(onDrawing.has(id), `${id} is on a Drawing tab`)
    assert.deepEqual(CATALOG.find((c) => c.id === id).where, ['drawing'], `${id} applies in the Drawing workspace only`)
    assert.deepEqual(COMMAND_ICONS[id], { glyph: id }, `${id} draws its own glyph`)
    assert.ok(DRAWING_GLYPHS[id]?.length > 40, `${id} is drawn`)
  }
  // ... and nothing else is on them.
  for (const id of onDrawing) assert.ok(id.startsWith('drawing.'), id)
  // Every drawing glyph belongs to a command (none left over).
  for (const key of Object.keys(DRAWING_GLYPHS)) assert.ok(drawingIds.includes(key), key)
})

test('a built Drawing tool runs the open sheet\'s own handler, and needs a sheet; a tool not built yet refuses with the shared words', async () => {
  const { NOT_BUILT, NOT_YET, ELSEWHERE } = await import('../src/lib/commands/catalog.ts')
  const { availability } = await import('../src/lib/commands/core.ts')
  const at = (drawing) => ({ context: 'drawing', selectedParts: 0, parts: 1, facesPicked: 0, toolOpen: false, bench: null, drawing })
  const notYet = new Map(NOT_BUILT.map(([id, , why]) => [id, why]))
  const elsewhere = new Set(ELSEWHERE.map(([id]) => id))
  const built = CATALOG.filter((c) => c.id.startsWith('drawing.') && !notYet.has(c.id) && !elsewhere.has(c.id))
  assert.ok(built.length >= 25, `${built.length} built`)
  for (const c of built) {
    assert.match(availability(c, at(null)), /^Open a drawing first/, `${c.id} without a sheet`)
    assert.match(availability(c, { context: 'part', selectedParts: 0, parts: 1 }), /^Not in the Part workspace/, c.id)
  }
  const entry = (id) => CATALOG.find((c) => c.id === id)
  assert.equal(availability(entry('drawing.measure'), at({ views: 3, viewSelected: false })), null)
  assert.equal(availability(entry('drawing.measure'), at({ views: 0, viewSelected: false })), 'The sheet has no views yet')
  assert.equal(availability(entry('drawing.view.delete'), at({ views: 3, viewSelected: false })), 'Click a view on the sheet first')
  assert.equal(availability(entry('drawing.view.delete'), at({ views: 3, viewSelected: true })), null)
  for (const [id, why] of notYet) if (id.startsWith('drawing.')) assert.equal(availability(entry(id), at({ views: 3, viewSelected: true })), NOT_YET[why], id)
  // A standard view is added once, as the Sheet panel's + offers only the
  // missing ones: TOP on the sheet greys Top, not Left.
  const sheetWith = at({ views: 3, viewSelected: false, viewKinds: ['front', 'top', 'isometric'] })
  assert.equal(availability(entry('drawing.view.top'), sheetWith), 'TOP is already on the sheet')
  assert.equal(availability(entry('drawing.view.isometric'), sheetWith), 'ISOMETRIC is already on the sheet')
  assert.equal(availability(entry('drawing.view.left'), sheetWith), null)
  // The runs: the sheet's handlers or the sheet tool, never a copy of them.
  const app = read('lib', 'commands', 'app.ts')
  assert.match(app, /DRAWING_MEASURES\.map\(\(\[id, mode\]\) => \[id, \(\) => toggleSheetTool\(\{ kind: 'measure', mode \}\)\]\)/)
  assert.match(app, /DRAWING_DIMENSIONS\.map\(\(\[id, mode\]\) => \[id, \(\) => toggleSheetTool\(\{ kind: 'dimension', mode \}\)\]\)/)
  assert.match(app, /`drawing\.export\.\$\{fmt\}`, \(\) => onSheet\(\(h\) => h\.download\(fmt\)\)/)
  const ws = read('components', 'panels', 'DrawingsWorkspace.tsx')
  assert.match(ws, /store\.setHandlers\(\{/, 'the workspace registers its handlers')
  assert.match(ws, /download: \(f\) => void handleDownload\(f\)/, 'Export runs the Download menu\'s handler')
  assert.match(ws, /onToggleTitleBlock=\{toggleTitleBlock\}/, 'the Title block button and the ribbon share one toggle')
  assert.match(ws, /store\.setHandlers\(null\)/, 'and withdraws them when it goes')
})

test('the Annotate menu on the sheet is gone: the ribbon\'s Annotate tab replaces it, and no longer says a new dimension is unavailable', () => {
  const overlays = read('components', 'panels', 'drawing-overlays.tsx')
  assert.doesNotMatch(overlays, /AnnotateMenu|adding one by picking edges is not available yet/)
  const ws = read('components', 'panels', 'DrawingsWorkspace.tsx')
  assert.doesNotMatch(ws, /onPickDimension/)
})


// ── The Assembly, Simulate and DFM workspaces' ribbons (Varun 2026-12-15:
// "no ribbons for assembly / drawing / simulation / DFM?" ... "put all the
// icons in .. we can connect the icons slowly as we evolve ... this needs to
// be comprehensive on the ui") ──────────────────────────────────────────────

const WORKSPACE_TABS = [
  ['assembly', 'asm.', ASSEMBLY_TABS],
  ['simulate', 'sim.', SIMULATE_TABS],
  ['dfm', 'dfm.', DFM_TABS],
]

test('the Assembly, Simulate and DFM workspaces have their tabs, in the order an engineer works', () => {
  const groups = (tabs, label) => tabs.find((t) => t.label === label).groups.map((g) => g.label)
  assert.deepEqual(ASSEMBLY_TABS.map((t) => t.label), ['Assemble', 'Joints', 'Motion', 'Check'])
  assert.deepEqual(groups(ASSEMBLY_TABS, 'Assemble'), ['Assembly', 'Components', 'Position', 'Solve'])
  assert.deepEqual(groups(ASSEMBLY_TABS, 'Joints'), ['Joints', 'Constrain', 'Couple', 'Edit'])
  assert.deepEqual(groups(ASSEMBLY_TABS, 'Motion'), ['Drive', 'Study'])
  assert.deepEqual(groups(ASSEMBLY_TABS, 'Check'), ['Clearance', 'Contact', 'Report'])
  assert.deepEqual(SIMULATE_TABS.map((t) => t.label), ['Study', 'Set up', 'Mesh', 'Run', 'Results'])
  assert.deepEqual(groups(SIMULATE_TABS, 'Study'), ['Study', 'Part'])
  assert.deepEqual(groups(SIMULATE_TABS, 'Set up'), ['Supports', 'Loads', 'Material', 'Contacts'])
  assert.deepEqual(groups(SIMULATE_TABS, 'Mesh'), ['Mesh', 'Control'])
  assert.deepEqual(groups(SIMULATE_TABS, 'Run'), ['Run'])
  assert.deepEqual(groups(SIMULATE_TABS, 'Results'), ['Show', 'Explore', 'Report', 'Study'])
  assert.deepEqual(DFM_TABS.map((t) => t.label), ['Process', 'Checks', 'Review'])
  assert.deepEqual(groups(DFM_TABS, 'Process'), ['Machining', 'Moulding and casting', 'Sheet and fabrication', '3D printing', 'Run'])
  assert.deepEqual(groups(DFM_TABS, 'Checks'), ['Moulding', 'Walls and corners', 'Holes', 'Turning', 'Printing', 'Sheet'])
  assert.deepEqual(groups(DFM_TABS, 'Review'), ['Findings', 'Report'])
})

test("each workspace's commands are on its tabs, apply only there, and draw their own glyph", async () => {
  const { WORKSPACE_GLYPHS } = await import('../src/lib/workspace-glyphs.ts')
  const owned = new Set()
  for (const [context, prefix, tabs] of WORKSPACE_TABS) {
    const onTabs = new Set(tabs.flatMap((t) => t.groups.flatMap(groupCommands)))
    const ids = CATALOG.map((c) => c.id).filter((id) => id.startsWith(prefix))
    assert.ok(ids.length >= 30, `${context}: ${ids.length} commands`)
    for (const id of ids) {
      owned.add(id)
      assert.ok(onTabs.has(id), `${id} is on a ${context} tab`)
      assert.deepEqual(CATALOG.find((c) => c.id === id).where, [context], `${id} applies in ${context} only`)
      assert.deepEqual(COMMAND_ICONS[id], { glyph: id }, `${id} draws its own glyph`)
      assert.ok(WORKSPACE_GLYPHS[id]?.length > 40, `${id} is drawn`)
    }
    // Nothing on a workspace's tabs that cannot run there.
    for (const id of onTabs) assert.ok(CATALOG.find((c) => c.id === id).where.includes(context), `${id} on a ${context} tab`)
  }
  // Every workspace glyph belongs to one of those commands (none left over).
  for (const key of Object.keys(WORKSPACE_GLYPHS)) assert.ok(owned.has(key), key)
})

test('a tool not built yet refuses with the shared words; a built one says what it needs, never a stand-in', async () => {
  const { NOT_BUILT, NOT_YET, ELSEWHERE } = await import('../src/lib/commands/catalog.ts')
  const { availability } = await import('../src/lib/commands/core.ts')
  const entry = (id) => CATALOG.find((c) => c.id === id)
  const notYet = new Map(NOT_BUILT.map(([id, , why]) => [id, why]))
  const elsewhere = new Map(ELSEWHERE.map(([id, , place]) => [id, place]))
  const base = { selectedParts: 0, parts: 2, facesPicked: 0, toolOpen: false, bench: null }
  const asm = (a) => ({ ...base, context: 'assembly', assembly: { open: true, instances: 2, mateKinds: [], selected: null, driveable: 0, ready: true, ...a } })
  const sim = (x) => ({ ...base, context: 'simulate', sim: { part: true, meshed: false, gap: 'Add a load: pick the faces it acts on', result: false, busy: false, ...x } })
  const dfm = (x) => ({ ...base, context: 'dfm', dfm: { part: true, report: null, focused: null, animated: false, running: false, settingsOk: true, ...x } })
  for (const [context, prefix] of WORKSPACE_TABS) {
    const state = context === 'assembly' ? asm({ selected: 'mated', instances: 3, mateKinds: ['Revolute', 'Revolute', 'Slider', 'Cylindrical'], driveable: 4 }) : context === 'simulate' ? sim({ meshed: true, gap: null, result: true }) : dfm({ report: { pack: 'fdm', verdicts: [] } })
    for (const c of CATALOG.filter((c) => c.id.startsWith(prefix))) {
      if (notYet.has(c.id)) assert.equal(availability(c, state), NOT_YET[notYet.get(c.id)], c.id)
      else if (elsewhere.has(c.id)) assert.equal(availability(c, state), elsewhere.get(c.id), c.id)
    }
  }
  // Assembly: what each needs.
  assert.match(availability(entry('asm.add-part'), asm({ open: false })), /^Make or open an assembly first/)
  assert.equal(availability(entry('asm.mate.revolute'), asm({ instances: 1 })), 'Place two parts first (Add part)')
  assert.equal(availability(entry('asm.mate.revolute'), asm({})), null)
  assert.match(availability(entry('asm.mate.gear'), asm({ mateKinds: ['Revolute'] })), /^Add two turning joints/)
  assert.equal(availability(entry('asm.move'), asm({ selected: null })), 'Click one placed part first')
  assert.equal(availability(entry('asm.move'), asm({ selected: 'ground' })), 'The first part placed is the ground: it never moves (move another part)')
  // Clearance is judged at the mates-solved pose: a part its mates hold is
  // not moved by hand (lib/assembly-tools placedRole).
  assert.equal(availability(entry('asm.move'), asm({ selected: 'held' })), 'Its mates hold it in place: drive a joint, or change a mate')
  assert.equal(availability(entry('asm.rotate'), asm({ selected: 'mated' })), null)
  assert.equal(availability(entry('asm.rotate'), asm({ selected: 'free' })), null)
  assert.equal(availability(entry('asm.drive'), asm({})), 'Add a Revolute, Slider or Cylindrical joint first')
  assert.match(availability(entry('asm.move'), { ...base, context: 'part' }), /^Not in the Part workspace/)
  // Simulate: the run needs the mesh, then a complete set-up; a result
  // view needs a result.
  assert.equal(availability(entry('sim.run'), sim({})), 'Make the mesh first (Mesh › Make mesh)')
  assert.equal(availability(entry('sim.run'), sim({ meshed: true })), 'First: Add a load: pick the faces it acts on')
  assert.equal(availability(entry('sim.run'), sim({ meshed: true, gap: null })), null)
  assert.equal(availability(entry('sim.result.stress'), sim({})), 'Run the study first (Run › Run study)')
  assert.equal(availability(entry('sim.support.fixed'), sim({ busy: true })), 'The study is busy (a mesh or a run is under way)')
  // DFM: a check shows the report's finding, or says which process checks it.
  const moulding = { pack: 'injection_molding', verdicts: [{ rule: 'mold.draft', verdict: { kind: 'pass', margin: { value: 1 } }, provenance: { kind: 'x' } }] }
  assert.equal(availability(entry('dfm.check.draft'), dfm({})), 'Run a check first (Process › Run check)')
  assert.equal(availability(entry('dfm.check.draft'), dfm({ report: moulding })), null)
  assert.equal(availability(entry('dfm.check.overhang'), dfm({ report: moulding })), 'Injection moulding does not check this: 3D printing (FDM) does')
  assert.match(availability(entry('dfm.run'), dfm({ settingsOk: false })), /^A setting of the process is not a number/)
  assert.equal(availability(entry('dfm.why'), dfm({ focused: 'mold.draft', animated: false })), 'Pick a finding to fix (a red one) first')
})

test("the workspaces' tools run the workspace's own handlers, never a copy of them", () => {
  const app = read('lib', 'commands', 'app.ts')
  assert.match(app, /'asm\.new': \(\) => onAssembly\(\(h\) => h\.newAssembly\(\)\)/)
  assert.match(app, /ASM_MATES\.map\(\(\[id, , tool\]\) => \[id, \(\) => onAssembly\(\(h\) => h\.startMate\(tool\)\)\]\)/)
  assert.match(app, /'asm\.move': \(\) => transformTool\('translate'\)/, 'Move is the move tool, on a placed part')
  assert.match(app, /SIM_SUPPORTS\.map\(\(\[id, kind\]\) => \[id, \(\) => onSim\(\(h\) => h\.addSupport\(kind\)\)\]\)/)
  assert.match(app, /'sim\.run': \(\) => onSim\(\(h\) => h\.run\(\)\)/)
  assert.match(app, /useDfmToolsStore\.getState\(\)\.handlers\?\.run\(\)/)
  assert.match(app, /const showPanel = \(\) => useCheckPanelStore\.getState\(\)\.setOpen\(true\)/, 'a DFM or Simulate command opens its panel first')
  // The Assembly card registers its own actions, and its buttons run them.
  const asm = read('components', 'panels', 'AssemblyWorkspace.tsx')
  assert.match(asm, /store\.setHandlers\(\{/)
  assert.match(asm, /store\.setHandlers\(null\)/, 'and withdraws them when it goes')
  assert.match(asm, /onClick=\{newAssembly\}/, 'the card\'s + and the ribbon\'s New assembly are one action')
  assert.match(asm, /onClick=\{\(\) => beginMate\(null\)\}/, 'the card\'s mate + and the ribbon\'s mate tools share one flow')
  assert.match(asm, /setMate\(afterPick\(mate, /, 'the steps are lib/assembly-tools\'s')
  assert.match(asm, /await addMate\(activeId, body\.kind, ca\.connector_id, cb\.connector_id, body\.couples\)/)
  assert.match(asm, /await dragJoint\(activeId, body\)/, 'Drive a joint is the kernel\'s drag')
  // The study panel: the same functions behind its buttons and the ribbon.
  const sim = read('components', 'panels', 'SimPanel.tsx')
  assert.match(sim, /onClick=\{\(\) => addSupportOf\(k\.id\)\}/)
  assert.match(sim, /onClick=\{\(\) => addLoadOf\('even'\)\}/)
  assert.match(sim, /<Results onEdit=\{changeSetup\} \/>/)
  assert.match(sim, /addSupport: \(k\) => actions\.current\?\.addSupport\(k\)/)
  assert.match(sim, /onClick=\{onFiner\}/, 'Finer on faces and the ribbon\'s Finer here are one action')
  // The DFM panel's process is the ribbon's (one choice), and its run is registered.
  const dfm = read('components', 'panels', 'DfmPanel.tsx')
  assert.match(dfm, /const pack = useDfmToolsStore\(\(s\) => s\.pack\)/)
  assert.doesNotMatch(dfm, /useState<DfmPackParams\['pack'\]>/, 'no second copy of the process')
  assert.match(dfm, /store\.setHandlers\(\{ run: \(\) => void runRef\.current\(false\) \}\)/)
  // The app shell: the check panel's open state is the store's.
  assert.match(read('App.tsx'), /const checkOpen = useCheckPanelStore\(\(s\) => s\.open\)/)
})

test('a placed part moves by hand through the instance route, and goes back if the kernel refuses', () => {
  const gizmo = read('components', 'viewport', 'AssemblyInstanceGizmo.tsx')
  assert.match(gizmo, /await transformInstance\(assemblyId, instanceId, matrix\)/, 'PATCH /api/assembly/{id}/instance/{iid}')
  assert.match(gizmo, /composeRowMajor\(now\.position, now\.quaternion/, 'the whole pose, row-major')
  assert.match(gizmo, /target\.position\.set\(\.\.\.start\.position\)/, 'a refused move is undone on screen')
  assert.match(gizmo, /docs\.forgetCheck\(\)/, 'the clearance answer was for the old place')
  assert.match(gizmo, /const handleOn = \(role === 'mated' \|\| role === 'free'\)/, 'no handle on the ground or on a part its mates hold')
  assert.match(gizmo, /if \(mated\) await solveAssembly\(assemblyId\)/, 'a mated part is solved again from where it was put')
  assert.match(read('components', 'viewport', 'CADViewport.tsx'), /<AssemblyInstanceGizmo \/>/)
  assert.match(read('lib', 'assembly-doc.ts'), /call<AssemblySummary>\('PATCH', `\/api\/assembly\/\$\{id\}\/instance\/\$\{instanceId\}`, \{ transform \}\)/)
})
