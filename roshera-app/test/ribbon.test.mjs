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
import { DRAWING_TABS, PART_TABS, RIBBON_LABEL, SKETCH_TAB, groupCommands, ribbonTabs } from '../src/lib/commands/ribbon.ts'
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

const ALL_TABS = [...PART_TABS, SKETCH_TAB, ...DRAWING_TABS]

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

test("a group's menu is a menu (Escape closes it); the ribbon goes with the Part and Drawing workspaces", () => {
  // The old rail's flyout stayed open after Escape and over the Drawing
  // workspace (2026-11-19): it was the Part rail, shown everywhere. The
  // ribbon is a menu that Escape closes, and its tabs follow the workspace:
  // since 2026-12-15 the Drawing workspace has its own (DRAWING_TABS; Varun:
  // "even in drawing ... there are no annotate tools, no measuring tools").
  // Assembly, DFM and Simulate keep their own panels and no ribbon.
  assert.match(read('components', 'layout', 'Ribbon.tsx'), /<DropdownMenu[ >]/)
  assert.match(read('App.tsx'), /\{\(docMode === 'part' \|\| docMode === 'drawing'\) && <Ribbon \/>\}/)
  assert.deepEqual(ribbonTabs('drawing').map((t) => t.id), DRAWING_TABS.map((t) => t.id))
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
  // The ribbon keeps the tab chosen by id across workspaces: no Drawing tab
  // may share a Part tab's id, or Annotate in one would open Annotate in the other.
  const partIds = new Set(PART_TABS.map((t) => t.id))
  for (const t of DRAWING_TABS) assert.ok(!partIds.has(t.id), t.id)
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
