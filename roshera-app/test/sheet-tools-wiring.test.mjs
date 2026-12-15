// Run: node --experimental-strip-types --test test/sheet-tools-wiring.test.mjs
//
// Measure and Add dimension on the drawing sheet, wired (Varun 2026-12-15:
// "nothing for user to measure in drawing, to annotate"). The geometry is
// lib/sheet-measure (test/sheet-measure.test.mjs); these pin what the sheet
// does with it: while a tool is in force a click PICKS (it does not select a
// view, open a dimension or start a drag), Esc goes to the tool first, the
// marks ride the sheet, and a dimension is added through the kernel's route
// naming features -- never a number.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const read = (...p) => readFileSync(join(here, '..', 'src', ...p), 'utf8').replace(/\r\n/g, '\n')
const ws = read('components', 'panels', 'DrawingsWorkspace.tsx')
const tools = read('components', 'panels', 'SheetTools.tsx')
const api = read('lib', 'drawings-api.ts')

/** The body of a `const name = useCallback(` in the workspace. */
function callback(name) {
  const start = ws.indexOf(`const ${name} = useCallback(`)
  assert.ok(start >= 0, name)
  return ws.slice(start, ws.indexOf('\n  )\n', start))
}

test('with a tool in force a click on the sheet picks, before anything else it could mean', () => {
  const click = callback('onSheetClick')
  const pick = click.indexOf('sheetToolRef.current.click(e.clientX, e.clientY)')
  assert.ok(pick > 0, 'the click goes to the tool')
  assert.ok(pick < click.indexOf("closest('[data-dim-id]')"), 'before a dimension would open')
  assert.ok(pick < click.indexOf('setSelectedViewId(viewAt('), 'before a view would be selected')
  // A pan that ends on the sheet is not a pick.
  assert.match(click.slice(0, pick), /Math\.hypot\(e\.clientX - s\.startX, e\.clientY - s\.startY\) > 4\) return/)
})

test('with a tool in force a press neither drags a dimension nor a view: it only pans', () => {
  const down = callback('onCanvasMouseDown')
  assert.match(down, /const toolOn = sheetToolRef\.current !== null/)
  assert.match(down, /const dimEl = toolOn \? null : /)
  assert.match(down, /if \(!toolOn && beginViewDrag\(e\.clientX, e\.clientY\)\)/)
})

test('the pointer aims the tool; Esc goes to the tool before it lets go of a view', () => {
  const hover = callback('onCanvasHover')
  assert.match(hover, /tool\.move\(e\.clientX, e\.clientY\)/)
  assert.match(hover, /el\.style\.cursor = 'crosshair'/)
  const keys = ws.slice(ws.indexOf("if (docMode !== 'drawing') return\n    const onKey"))
  const esc = keys.indexOf('sheetToolRef.current.escape()')
  assert.ok(esc > 0 && esc < keys.indexOf('if (!selectedViewId) return'), 'Esc to the tool first')
  // Esc clears the picks, then puts the tool down.
  assert.match(tools, /if \(st\.picks\.length > 0 \|\| st\.refusal\) setSt\(\(cur\) => \(\{ \.\.\.cur, picks: \[\], refusal: null \}\)\)\n    else useDrawingSheetStore\.getState\(\)\.setTool\(null\)/)
})

test('the marks ride the sheet in sheet millimetres, and the readout is on screen', () => {
  assert.match(ws, /\{sheetTool\.overlay && \(/)
  const overlay = ws.slice(ws.indexOf('{sheetTool.overlay && ('), ws.indexOf('{lookShown?.rect && ('))
  assert.match(overlay, /width: `\$\{displayW\}px`/)
  assert.match(overlay, /transform: `translate\(calc\(-50% \+ \$\{pan\.x\}px\), calc\(-50% \+ \$\{pan\.y\}px\)\)`/)
  assert.match(tools, /<svg viewBox=\{`0 0 \$\{sheetMm\.w\} \$\{H\}`\}/)
  assert.match(ws, /\{sheetTool\.card\}/)
})

test('a pick is taken on the paper under the cursor, the reach a fixed number of screen pixels', () => {
  assert.match(tools, /sheetPointMm\(\{ x: clientX, y: clientY \}, rect, \{ widthMm: sheetMm\.w, heightMm: sheetMm\.h \}\)/)
  assert.match(tools, /tol: \(SNAP_PX \* sheetMm\.w\) \/ rect\.width/)
  assert.match(tools, /pickOnSheet\(views, at\.p, at\.tol\)/)
  assert.match(tools, /measure\(st\.picks\[0\], st\.picks\[1\] \?\? null, byId, tool\.mode\)/)
})

test("a dimension is added through the kernel's route, naming features; the circle's cylinder is asked, not guessed", () => {
  assert.match(tools, /addDrawingDimension\(drawingId, view\.id, choice\.request\)/)
  assert.match(tools, /choicesFor\(tool\.mode, dimensionChoices\(st\.picks\[0\], st\.picks\[1\] \?\? null, byId\)\)/)
  // One cylinder (or cone) among the rim's faces, else none.
  assert.match(tools, /faceSurfaceType\(f\)/)
  assert.match(tools, /kinds\[i\] === 'cylinder' \|\| kinds\[i\] === 'cone'/)
  assert.match(tools, /const axisFace = round\.length === 1 \? round\[0\] : null/)
  // The kernel's refusal is shown in its words; nothing is added.
  assert.match(tools, /refusal: e instanceof Error \? e\.message : String\(e\)/)
  // The route: the view and the dimension, nothing else (no value).
  const add = api.slice(api.indexOf('export async function addDrawingDimension'))
  assert.match(add, /`\$\{API_HOST\}\/api\/drawings\/\$\{drawingId\}\/added-dimensions`/)
  assert.match(add, /body: JSON\.stringify\(\{ view, dimension \}\)/)
  // Added: the sheet is read again and the notice says what the kernel measured.
  assert.match(ws, /onAdded: \(drawingId, text\) => \{\n      setRemovedView\(null\)\n      noteFor\(drawingId, 'done', text\)\n      void refreshActive\(drawingId\)/)
})

test('a tool taken up closes the cards the sheet had open, and a new sheet starts with no tool', () => {
  const effect = ws.slice(ws.indexOf('if (!toolInForce) return'), ws.indexOf('}, [toolInForce])'))
  assert.match(effect, /setDimEdit\(null\)/)
  assert.match(effect, /setTitleBlockOpen\(false\)/)
  assert.match(effect, /setSelectedViewId\(null\)/)
  const store = read('stores', 'drawing-sheet-store.ts')
  assert.match(store, /if \(get\(\)\.sheet\?\.id !== sheet\?\.id\) set\(\{ sheet, tool: null, sizeOpen: false \}\)/)
})
