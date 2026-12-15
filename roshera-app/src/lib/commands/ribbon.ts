/**
 * The ribbon's layout (U1 slice 2b). Studied by operating SolidCraft 0.62 live
 * (2026-12-12, `.scratch-solidcraft/study.md`); Varun: "parity is essential",
 * "it has to feel uncluttered".
 *
 * A group shows its most used tools as buttons (up to eight; a wide tab
 * scrolls sideways); the ▾ under its label opens the group's menu, in
 * sections. `menu` lists the WHOLE group --
 * the buttons are a subset of it, never the other way round. Everything
 * about a tool (label, icon, key, why it cannot run now) comes from the
 * registry command, never from here.
 *
 * The tabs follow where you are: the Part workspace has SolidCraft's tabs in
 * its order (Solid, Surface, Insert, Inspect, Annotate, Manage, View, Sheet
 * Metal, Weldments; its Assemble tab is our Assembly workspace); an open
 * sketch has its own Sketch tab, ending in Finish and Cancel. Every tool
 * SolidCraft offers on those tabs is here (Varun 2026-12-14: "put all the
 * icons in .. we can connect the icons slowly as we evolve ... this needs to
 * be comprehensive on the ui"; "the number of tools are too less right
 * now"). One we cannot run yet is greyed with the reason (catalog
 * `NOT_BUILT`, `ELSEWHERE`), so the ribbon shows the whole product and never
 * a button that pretends.
 *
 * Dependency free (`test/ribbon.test.mjs`).
 */

import type { Context } from './core.ts'
import { SKETCH_CONSTRAINTS, type CommandId, type SketchConstraint } from './catalog.ts'
import type { MateToolId } from '../assembly-tools.ts'
import type { DfmCheck } from '../dfm-checks.ts'

/** One section of a group's menu: an optional heading and its commands. */
export interface MenuSection {
  title?: string
  ids: readonly CommandId[]
}

export interface RibbonGroup {
  label: string
  /** The buttons on the ribbon (up to eight), each also in `menu`. */
  shown: readonly CommandId[]
  /** Everything in the group, in sections. */
  menu: readonly MenuSection[]
}

export interface RibbonTab {
  id: string
  label: string
  /** A contextual tab (the sketch's) is drawn in its own colour. */
  contextual?: boolean
  groups: readonly RibbonGroup[]
}

const CONSTRAINTS: readonly CommandId[] = SKETCH_CONSTRAINTS.map(
  ([kind]) => `sketch.constrain.${kind.toLowerCase() as Lowercase<SketchConstraint>}` as const,
)

/** A group whose buttons are all of it. */
const whole = (label: string, ids: readonly CommandId[]): RibbonGroup => ({ label, shown: ids, menu: [{ ids }] })

/** Sketch, the first group of the Solid, Surface, Sheet Metal and Weldments
 *  tabs (SolidCraft's Create Sketch on each). */
const SKETCH_GROUP: RibbonGroup = whole('Sketch', ['sketch.new'])

/** Configure, on the Solid, Sheet Metal, Weldments and Sketch tabs. */
const CONFIGURE_GROUP: RibbonGroup = whole('Configure', ['manage.parameters', 'manage.config-table', 'manage.configure'])

export const PART_TABS: readonly RibbonTab[] = [
  {
    id: 'solid',
    label: 'Solid',
    groups: [
      {
        label: 'Sketch',
        shown: ['sketch.new', 'model.edit-sketch', 'sketch3d.new'],
        menu: [
          { ids: ['sketch.new', 'model.edit-sketch'] },
          { title: '3D sketch', ids: ['sketch3d.new', 'sketch3d.line', 'sketch3d.arc', 'sketch3d.spline', 'sketch3d.control-spline', 'sketch3d.blend', 'sketch3d.point'] },
        ],
      },
      {
        label: 'Create',
        shown: ['model.extrude', 'model.revolve', 'model.hole', 'model.sweep', 'model.loft', 'create.box', 'create.cylinder', 'model.thread'],
        menu: [
          { ids: ['model.extrude', 'model.revolve', 'model.hole', 'model.sweep', 'model.loft', 'model.pipe', 'model.coil', 'model.thread'] },
          { title: 'Primitives', ids: ['create.box', 'create.cylinder', 'create.sphere', 'create.cone', 'create.torus', 'create.wedge'] },
          { title: 'From bodies', ids: ['model.bounding-solid', 'model.boundary-fill', 'model.cell-grid'] },
          { title: 'Features', ids: ['model.rib', 'model.web', 'model.emboss', 'model.dome', 'model.boss', 'model.lip', 'model.snap-fit', 'model.rest', 'model.shaft-spline'] },
        ],
      },
      {
        label: 'Modify',
        shown: ['model.fillet', 'model.chamfer', 'model.shell', 'model.press-pull', 'model.draft', 'model.offset-face', 'model.split-body', 'model.scale'],
        menu: [
          { title: 'Edges', ids: ['model.fillet', 'model.fillet-variable', 'model.fillet-linear', 'model.fillet-stations', 'model.chamfer', 'model.vertex-chamfer'] },
          { title: 'Faces', ids: ['model.press-pull', 'model.draft', 'model.offset-face', 'model.transform-face', 'model.replace-face', 'model.split-face', 'model.delete-face'] },
          { title: 'Bodies', ids: ['model.shell', 'model.finger-joint', 'model.split-body', 'model.scale', 'edit.delete'] },
          { title: 'Specialise', ids: ['sheet.convert', 'model.dogbone', 'model.tab-slot'] },
          { ids: ['model.delete-step'] },
        ],
      },
      // SolidCraft's one Combine (Modify › Bodies), as our three buttons.
      whole('Combine', ['boolean.union', 'boolean.subtract', 'boolean.intersect']),
      {
        label: 'Arrange',
        shown: ['tool.move', 'tool.rotate', 'pattern.mirror', 'pattern.linear', 'pattern.circular', 'pattern.path', 'model.align'],
        menu: [
          { title: 'Move', ids: ['tool.move', 'tool.rotate', 'tool.transform-space', 'model.align', 'model.align-scan'] },
          { title: 'Copy', ids: ['pattern.mirror', 'pattern.linear', 'pattern.circular', 'pattern.path'] },
        ],
      },
      CONFIGURE_GROUP,
      {
        label: 'Construct',
        shown: ['construct.plane', 'construct.offset-plane', 'construct.angle-plane', 'construct.midplane', 'construct.axis', 'construct.axis-edge', 'construct.point', 'construct.point-vertex'],
        menu: [
          {
            title: 'Planes',
            ids: [
              'construct.plane',
              'construct.offset-plane',
              'construct.angle-plane',
              'construct.midplane',
              'construct.plane-two-edges',
              'construct.plane-axis-point',
              'construct.plane-three-points',
              'construct.tangent-plane',
              'construct.plane-along-path',
              'construct.perpendicular-plane',
              'construct.plane-point-line',
            ],
          },
          { title: 'Axes', ids: ['construct.axis', 'construct.axis-cylinder', 'construct.axis-normal', 'construct.axis-two-planes', 'construct.axis-two-points', 'construct.axis-edge'] },
          {
            title: 'Points',
            ids: [
              'construct.point',
              'construct.point-vertex',
              'construct.point-two-edges',
              'construct.point-three-planes',
              'construct.point-centre',
              'construct.point-edge-plane',
              'construct.point-along-path',
              'construct.point-average',
            ],
          },
        ],
      },
    ],
  },
  {
    id: 'surface',
    label: 'Surface',
    groups: [
      SKETCH_GROUP,
      {
        label: 'Forms',
        shown: ['surface.form', 'surface.form-pipe', 'surface.form-surface', 'surface.weld-forms'],
        menu: [
          { ids: ['surface.form', 'surface.form-pipe', 'surface.form-surface', 'surface.weld-forms'] },
          { title: 'Blender', ids: ['surface.import-blender', 'surface.export-blender'] },
        ],
      },
      {
        label: 'Create',
        shown: ['surface.extrude', 'surface.revolve', 'surface.sweep', 'surface.loft', 'surface.thicken', 'surface.patch', 'surface.boundary', 'surface.offset'],
        menu: [
          { ids: ['surface.extrude', 'surface.revolve', 'surface.sweep', 'surface.loft', 'surface.thicken'] },
          { title: 'From edges and faces', ids: ['surface.boundary', 'surface.patch', 'surface.offset', 'surface.midsurface', 'surface.ruled', 'surface.blend'] },
        ],
      },
      {
        label: 'Edit',
        shown: ['surface.trim', 'surface.untrim', 'surface.extend', 'surface.stitch', 'surface.unstitch', 'model.split-body', 'surface.reverse-normal', 'surface.match'],
        menu: [
          { ids: ['surface.trim', 'surface.untrim', 'surface.extend', 'surface.stitch', 'surface.unstitch', 'model.split-body', 'surface.reverse-normal'] },
          { title: 'Shape', ids: ['surface.fair', 'surface.fillet', 'surface.chamfer', 'surface.match', 'surface.morph'] },
        ],
      },
      whole('Mesh', ['surface.reduce-mesh', 'surface.convert-mesh', 'surface.section-stack', 'insert.mesh', 'file.export.stl']),
    ],
  },
  {
    id: 'insert',
    label: 'Insert',
    groups: [
      {
        label: 'Files',
        shown: ['file.import-step', 'insert.mesh', 'insert.point-cloud', 'insert.design', 'file.export.stl', 'insert.pcb'],
        menu: [
          { title: 'Bring in', ids: ['file.import-step', 'insert.mesh', 'insert.point-cloud', 'insert.design', 'insert.pcb'] },
          { title: 'Send out', ids: ['file.export.stl', 'insert.slicer', 'insert.app'] },
        ],
      },
      whole('Images', ['insert.canvas', 'insert.decal', 'insert.edit-canvas']),
      whole('2D', ['insert.dxf', 'insert.svg', 'insert.airfoil']),
      {
        label: 'Library',
        shown: ['insert.fastener', 'insert.standard-parts', 'insert.part-size', 'insert.gear', 'insert.pulley', 'insert.part'],
        menu: [
          { ids: ['insert.fastener', 'insert.standard-parts', 'insert.part-size', 'insert.part', 'insert.ordering-code'] },
          { title: 'Gears and pulleys', ids: ['insert.gear', 'insert.edit-gear', 'insert.pulley'] },
        ],
      },
      whole('Links', ['insert.update-links', 'insert.break-link']),
    ],
  },
  {
    id: 'inspect',
    label: 'Inspect',
    groups: [
      whole('Measure', ['inspect.measure', 'inspect.distance', 'inspect.dimensions', 'annotate.note', 'inspect.mass']),
      whole('Section', ['inspect.section']),
      {
        label: 'Check',
        shown: ['inspect.interference', 'inspect.draft-analysis', 'inspect.access', 'inspect.check-contact', 'inspect.overhang', 'inspect.thickness', 'inspect.compare', 'inspect.bom'],
        menu: [
          { ids: ['inspect.interference', 'inspect.check-contact', 'inspect.compare'] },
          { title: 'Manufacturing (DFM)', ids: ['inspect.draft-analysis', 'inspect.access', 'inspect.overhang', 'inspect.thickness', 'inspect.socket-reach'] },
          { title: 'Report', ids: ['inspect.bom', 'inspect.colours', 'inspect.surface-types', 'inspect.review'] },
        ],
      },
      {
        label: 'Surface quality',
        shown: ['inspect.zebra', 'inspect.curvature-map', 'inspect.curvature-comb', 'inspect.isocurve', 'inspect.min-radius', 'inspect.continuity'],
        menu: [
          { ids: ['inspect.zebra', 'inspect.curvature-map', 'inspect.curvature-comb', 'inspect.isocurve', 'inspect.control-net'] },
          { ids: ['inspect.min-radius', 'inspect.environment-map', 'inspect.continuity'] },
        ],
      },
      whole('History', ['inspect.play-history', 'inspect.dependents', 'inspect.design']),
    ],
  },
  {
    id: 'annotate',
    label: 'Annotate',
    groups: [
      whole('Plane', ['annotate.plane']),
      whole('Measure', ['annotate.dimension']),
      whole('GD&T', ['annotate.gdt', 'annotate.datum']),
      whole('Notes', ['annotate.note']),
      whole('Markup', ['annotate.brush']),
    ],
  },
  {
    id: 'manage',
    label: 'Manage',
    groups: [
      whole('Parameters', ['manage.parameters', 'manage.parameter-graph', 'manage.move-parameter', 'manage.import-parameters', 'manage.export-parameters']),
      whole('Configurations', ['manage.config-table', 'manage.configure', 'manage.config-rules', 'manage.config-preview']),
      {
        label: 'Materials',
        shown: ['manage.material', 'manage.appearance', 'manage.validate-material', 'manage.local-library', 'manage.export-library', 'manage.apply-library'],
        menu: [
          { ids: ['manage.material', 'manage.appearance'] },
          { title: 'Library', ids: ['manage.validate-material', 'manage.local-library', 'manage.export-library', 'manage.apply-library'] },
        ],
      },
      whole('Rules', ['manage.sheet-rules', 'manage.plastic-rules', 'manage.assign-plastic']),
      whole('Design', ['manage.units', 'manage.compute-all', 'manage.checkpoint', 'manage.restore-checkpoint']),
    ],
  },
  {
    id: 'view',
    label: 'View',
    groups: [
      {
        label: 'Views',
        shown: ['view.restore-named', 'view.save-named', 'view.fit', 'view.isometric', 'view.orbit'],
        menu: [
          { title: 'Named views', ids: ['view.restore-named', 'view.save-named', 'view.rename-named', 'view.delete-named', 'view.list-named'] },
          { ids: ['view.fit', 'view.isometric', 'view.navigation-tool', 'view.orbit'] },
        ],
      },
      whole('Orient', ['view.front', 'view.back', 'view.left', 'view.right', 'view.top', 'view.bottom']),
      {
        label: 'Show',
        shown: ['view.focus', 'view.visual-style', 'view.grid', 'view.ground-shadow'],
        menu: [
          { ids: ['view.focus', 'view.visual-style', 'view.grid', 'view.ground-shadow'] },
          { title: 'Panels', ids: ['view.navigation-bar', 'view.browser', 'view.history', 'view.ribbon-tabs-only'] },
        ],
      },
      {
        label: 'Pick',
        shown: ['pick.part', 'pick.face', 'pick.edge', 'pick.vertex', 'view.box-select', 'view.lasso-select'],
        menu: [
          { ids: ['tool.select'] },
          { title: 'What a click picks', ids: ['pick.part', 'pick.face', 'pick.edge', 'pick.vertex'] },
          { title: 'Pick many', ids: ['view.box-select', 'view.lasso-select'] },
          { title: 'In a sketch', ids: ['view.sketch-filters'] },
        ],
      },
    ],
  },
  {
    id: 'sheet-metal',
    label: 'Sheet Metal',
    groups: [
      SKETCH_GROUP,
      {
        label: 'Create',
        shown: ['sheet.flange', 'sheet.path-flange', 'sheet.hem', 'sheet.fold', 'sheet.tab', 'sheet.jog', 'sheet.perforate', 'sheet.convert'],
        menu: [
          { ids: ['sheet.flange', 'sheet.path-flange', 'sheet.hem', 'sheet.fold', 'sheet.tab', 'sheet.perforate', 'sheet.press-in', 'sheet.jog'] },
          { title: 'From a solid', ids: ['sheet.convert', 'sheet.recognize'] },
        ],
      },
      whole('Flat', ['sheet.unfold', 'sheet.refold', 'sheet.flat-pattern', 'sheet.corner-join']),
      whole('Output', ['sheet.export-dxf', 'sheet.bend-table']),
      whole('Rules', ['manage.sheet-rules']),
      CONFIGURE_GROUP,
    ],
  },
  {
    id: 'weldments',
    label: 'Weldments',
    groups: [
      SKETCH_GROUP,
      whole('Create', ['weld.frame-member', 'weld.weld', 'weld.end-cap', 'weld.plate', 'weld.endplate', 'weld.gusset']),
      whole('Modify', ['weld.rotate-member', 'weld.trim-extend']),
      CONFIGURE_GROUP,
    ],
  },
]

export const SKETCH_TAB: RibbonTab = {
  id: 'sketch',
  label: 'Sketch',
  contextual: true,
  groups: [
    {
      label: 'Create',
      shown: ['sketch.draw.line', 'sketch.draw.rectangle', 'sketch.draw.circle', 'sketch.draw.arc3', 'sketch.draw.xline', 'sketch.draw.slot', 'sketch.draw.polygon', 'sketch.draw.spline'],
      menu: [
        {
          title: 'Construction lines',
          ids: [
            'sketch.draw.xline',
            'sketch.draw.xline-horizontal',
            'sketch.draw.xline-vertical',
            'sketch.draw.xline-angle',
            'sketch.draw.xline-parallel',
            'sketch.draw.xline-perpendicular',
            'sketch.draw.xline-tangent-point',
            'sketch.draw.xline-tangent-curve',
            'sketch.draw.xline-common-tangent',
            'sketch.draw.xline-bisector',
          ],
        },
        { title: 'Line', ids: ['sketch.draw.line', 'sketch.draw.midpoint-line', 'sketch.draw.centerline'] },
        {
          title: 'Rectangle',
          ids: ['sketch.draw.rectangle', 'sketch.draw.rectangle-3pt', 'sketch.draw.center-rectangle', 'sketch.draw.rectangle-edge-centre', 'sketch.draw.rounded-rectangle'],
        },
        { title: 'Circle', ids: ['sketch.draw.circle', 'sketch.draw.circle-2pt', 'sketch.draw.circle-3pt', 'sketch.draw.circle-2tan', 'sketch.draw.circle-3tan'] },
        { title: 'Arc', ids: ['sketch.draw.arc3', 'sketch.draw.arc-center', 'sketch.draw.arc-tangent'] },
        { title: 'Slot', ids: ['sketch.draw.slot', 'sketch.draw.slot-overall', 'sketch.draw.slot-centre', 'sketch.draw.slot-arc3', 'sketch.draw.slot-arc-centre'] },
        { title: 'Polygon', ids: ['sketch.draw.polygon', 'sketch.draw.polygon-circumscribed', 'sketch.draw.polygon-edge'] },
        { title: 'Spline', ids: ['sketch.draw.spline-fit', 'sketch.draw.spline', 'sketch.draw.spline-degree5'] },
        {
          title: 'More',
          ids: [
            'sketch.draw.infinite-line',
            'sketch.draw.point',
            'sketch.draw.ellipse',
            'sketch.draw.conic',
            'sketch.draw.text',
            'sketch.draw.crosshairs',
            'sketch.draw.divide-curve',
            'sketch.draw.equation-curve',
          ],
        },
      ],
    },
    {
      label: 'Modify',
      shown: ['sketch.modify.trim', 'sketch.offset', 'sketch.modify.fillet', 'sketch.modify.extend', 'sketch.modify.chamfer', 'sketch.modify.break', 'sketch.modify.move', 'sketch.modify.transform'],
      menu: [
        { ids: ['sketch.modify.trim', 'sketch.modify.extend', 'sketch.modify.break', 'sketch.offset', 'sketch.modify.merge-lines', 'sketch.modify.blend-curve'] },
        { title: 'Corners', ids: ['sketch.modify.fillet', 'sketch.modify.chamfer', 'sketch.modify.chamfer-angle', 'sketch.modify.chamfer-two'] },
        { title: 'Move', ids: ['sketch.modify.move', 'sketch.modify.transform', 'sketch.modify.scale', 'sketch.modify.clipboard', 'sketch.modify.group'] },
      ],
    },
    whole('Pattern', ['sketch.modify.mirror', 'sketch.modify.circular-pattern', 'sketch.linear-pattern']),
    {
      label: 'Constrain',
      shown: [
        'sketch.dimension',
        'sketch.constrain.horizontal',
        'sketch.constrain.vertical',
        'sketch.constrain.coincident',
        'sketch.constrain.tangent',
        'sketch.constrain.equal',
        'sketch.constrain.parallel',
        'sketch.constrain.perpendicular',
      ],
      menu: [
        { ids: ['sketch.dimension'] },
        { title: 'Relations', ids: [...CONSTRAINTS, 'sketch.constrain.collinear', 'sketch.constrain.curvature', 'sketch.constrain.polygon', 'sketch.fix'] },
        { title: 'Automatic', ids: ['sketch.constrain.auto', 'sketch.constrain.auto-datum', 'sketch.constrain.constrainer'] },
        { ids: ['sketch.modify.group'] },
      ],
    },
    {
      label: 'Reference',
      shown: ['sketch.ref.project', 'sketch.ref.intersect', 'sketch.ref.include-3d', 'sketch.ref.intersection-curve', 'insert.dxf'],
      menu: [
        {
          title: 'From the part',
          ids: [
            'sketch.ref.project',
            'sketch.ref.intersect',
            'sketch.ref.include-3d',
            'sketch.ref.project-surface',
            'sketch.ref.intersection-curve',
            'sketch.ref.spun-profile',
            'sketch.ref.isoparametric',
            'sketch.ref.mesh-section',
          ],
        },
        { title: 'From a file', ids: ['insert.dxf', 'insert.svg', 'insert.airfoil', 'insert.canvas'] },
      ],
    },
    whole('Inspect', ['sketch.report']),
    CONFIGURE_GROUP,
    whole('Edit', ['sketch.select', 'sketch.construction', 'sketch.delete', 'sketch.undo']),
    { label: 'Exit', shown: ['sketch.finish', 'sketch.cancel'], menu: [{ ids: ['sketch.finish', 'sketch.cancel', 'sketch.finish-auto'] }] },
  ],
}

/**
 * The Drawing workspace's tabs (Varun 2026-12-15: "even in drawing ... there
 * are no annotate tools, no measuring tools ... nothing for user to measure
 * in drawing, to annotate, to build tables ... look at solidcraft.. even
 * solidcraft is bad right now... but this definitely can improve").
 * SolidCraft's four (DRAWING LAYOUT, ANNOTATE, PARTS, REVIEW;
 * `.scratch-solidcraft/parity-per-screen.md` section 8), plus a Measure tab
 * it lacks, and what our own drawing toolkit plans beyond it (vault
 * specs/2026-12-03-drawing-tools-complete.md: callouts, dimension groups,
 * restore and count, general notes, datum targets, hole, thread and location
 * tables). Tab ids differ from the Part tabs' (the ribbon keeps the tab you
 * chose across workspaces by id).
 */
export const DRAWING_TABS: readonly RibbonTab[] = [
  {
    id: 'drawing-layout',
    label: 'Layout',
    groups: [
      {
        label: 'Views',
        shown: ['drawing.view.base', 'drawing.view.top', 'drawing.view.right', 'drawing.view.isometric', 'drawing.view.section', 'drawing.view.detail', 'drawing.view.auxiliary', 'drawing.view.break'],
        menu: [
          { title: 'Standard views', ids: ['drawing.view.base', 'drawing.view.front', 'drawing.view.top', 'drawing.view.right', 'drawing.view.left', 'drawing.view.bottom', 'drawing.view.isometric'] },
          { title: 'From a view', ids: ['drawing.view.section', 'drawing.view.detail', 'drawing.view.auxiliary', 'drawing.view.break', 'drawing.view.broken-out', 'drawing.view.crop'] },
          { title: 'Other', ids: ['drawing.view.draft', 'drawing.view.flat-pattern'] },
        ],
      },
      whole('Arrange', ['drawing.view.move', 'drawing.view.align', 'drawing.view.scale', 'drawing.view.hidden-lines', 'drawing.view.rotate', 'drawing.view.delete']),
      {
        label: 'Sheet',
        shown: ['drawing.sheet.size', 'drawing.sheet.first-angle', 'drawing.sheet.third-angle', 'drawing.sheet.title-block', 'drawing.sheet.border', 'drawing.sheet.add'],
        menu: [
          { ids: ['drawing.sheet.size', 'drawing.sheet.first-angle', 'drawing.sheet.third-angle', 'drawing.sheet.title-block', 'drawing.sheet.border', 'drawing.sheet.standard'] },
          { title: 'Sheets', ids: ['drawing.sheet.add', 'drawing.sheet.move-to', 'drawing.sheet.copy-to'] },
        ],
      },
      whole('Insert', ['drawing.sheet.image', 'drawing.sheet.sketch', 'drawing.sheet.hatch']),
    ],
  },
  {
    id: 'drawing-annotate',
    label: 'Annotate',
    groups: [
      {
        label: 'Dimension',
        shown: ['drawing.dimension.add', 'drawing.dimension.round', 'drawing.dimension.angle', 'drawing.dimension.hole', 'drawing.dimension.chamfer', 'drawing.dimension.chain', 'drawing.dimension.baseline', 'drawing.dimension.ordinate'],
        menu: [
          { ids: ['drawing.dimension.add', 'drawing.dimension.round', 'drawing.dimension.angle', 'drawing.dimension.arc-length'] },
          { title: 'Callouts', ids: ['drawing.dimension.hole', 'drawing.dimension.chamfer', 'drawing.dimension.pattern', 'drawing.dimension.pcd', 'drawing.dimension.thread'] },
          { title: 'Groups', ids: ['drawing.dimension.chain', 'drawing.dimension.baseline', 'drawing.dimension.ordinate'] },
          { title: 'From the model', ids: ['drawing.dimension.from-model'] },
        ],
      },
      {
        label: 'Edit',
        shown: ['drawing.annotate.tolerance', 'drawing.annotate.text', 'drawing.annotate.move', 'drawing.dimension.change-part', 'drawing.dimension.restore', 'drawing.dimension.count'],
        menu: [
          { ids: ['drawing.annotate.tolerance', 'drawing.annotate.text', 'drawing.annotate.move', 'drawing.dimension.change-part'] },
          { title: 'Added and suppressed', ids: ['drawing.dimension.restore', 'drawing.dimension.reattach', 'drawing.dimension.restyle', 'drawing.dimension.count', 'drawing.dimension.delete'] },
        ],
      },
      whole('Notes', ['drawing.note', 'drawing.leader', 'drawing.general-notes', 'drawing.revision-cloud']),
      whole('Symbols', ['drawing.symbol.centre-mark', 'drawing.symbol.centre-line', 'drawing.symbol.gdt', 'drawing.symbol.datum', 'drawing.symbol.datum-target', 'drawing.symbol.surface', 'drawing.symbol.weld']),
      whole('Tidy', ['drawing.tidy.dimensions', 'drawing.tidy.align', 'drawing.tidy.space']),
    ],
  },
  {
    id: 'drawing-measure',
    label: 'Measure',
    groups: [
      whole('Measure', ['drawing.measure', 'drawing.measure.distance', 'drawing.measure.angle', 'drawing.measure.radius']),
      whole('Between views', ['drawing.measure.paper']),
    ],
  },
  {
    id: 'drawing-tables',
    label: 'Tables',
    groups: [
      whole('Assembly', ['drawing.table.parts-list', 'drawing.table.bom', 'drawing.table.balloon', 'drawing.table.auto-balloon', 'drawing.table.renumber']),
      whole('Tables', ['drawing.table.hole', 'drawing.table.revision', 'drawing.table.general', 'drawing.table.bend', 'drawing.table.thread', 'drawing.table.location', 'drawing.table.edit']),
    ],
  },
  {
    id: 'drawing-review',
    label: 'Review',
    groups: [
      whole('Changes', ['drawing.update', 'drawing.check', 'drawing.compare', 'drawing.replace-model']),
      whole('Revision', ['drawing.revision', 'drawing.revise', 'drawing.revision-tag']),
      whole('Output', ['drawing.export.pdf', 'drawing.export.dxf', 'drawing.export.svg', 'drawing.print']),
    ],
  },
]

const MATE = (id: MateToolId) => `asm.mate.${id}` as const

/**
 * The Assembly workspace's tabs (Varun 2026-12-15: "no ribbons for assembly /
 * drawing / simulation / DFM?"). SolidCraft's ASSEMBLE tab and its Assemble
 * mode (`.scratch-solidcraft/parity-per-screen.md` section 6) split as a
 * mechanical engineer works: place the parts, join them, move them, check
 * them. Every mate kind the kernel enforces is a tool; the kinds it types but
 * refuses (Cam, Path, Symmetric) are greyed with the shared reason.
 */
export const ASSEMBLY_TABS: readonly RibbonTab[] = [
  {
    id: 'asm-assemble',
    label: 'Assemble',
    groups: [
      { label: 'Assembly', shown: ['asm.new'], menu: [{ ids: ['asm.new', 'asm.open'] }] },
      {
        label: 'Components',
        shown: ['asm.add-part', 'asm.remove-part', 'asm.insert-design', 'asm.standard-parts', 'asm.new-component', 'asm.pattern', 'asm.mirror', 'asm.replace'],
        menu: [
          { ids: ['asm.add-part', 'asm.remove-part', 'asm.replace'] },
          { title: 'Bring in', ids: ['asm.insert-design', 'asm.standard-parts', 'asm.new-component'] },
          { title: 'Copy', ids: ['asm.pattern', 'asm.mirror'] },
        ],
      },
      {
        label: 'Position',
        shown: ['asm.move', 'asm.rotate', 'asm.ground', 'asm.align', 'asm.capture-position', 'asm.revert-position'],
        menu: [
          { ids: ['asm.move', 'asm.rotate', 'asm.ground', 'asm.align'] },
          { title: 'Positions', ids: ['asm.capture-position', 'asm.revert-position'] },
        ],
      },
      whole('Solve', ['asm.solve', 'asm.dof']),
    ],
  },
  {
    id: 'asm-joints',
    label: 'Joints',
    groups: [
      {
        label: 'Joints',
        shown: [MATE('fastened'), MATE('revolute'), MATE('slider'), MATE('cylindrical'), MATE('planar'), MATE('ball'), MATE('pin-slot')],
        menu: [
          { ids: [MATE('fastened'), MATE('revolute'), MATE('slider'), MATE('cylindrical'), MATE('planar'), MATE('ball'), MATE('pin-slot')] },
          { title: 'Also called', ids: ['asm.mate.coincident', 'asm.mate.concentric'] },
          { title: 'More', ids: ['asm.rigid-group', 'asm.as-built', 'asm.joint-origin'] },
        ],
      },
      whole('Constrain', [MATE('distance'), MATE('angle'), MATE('parallel'), MATE('tangent')]),
      {
        label: 'Couple',
        shown: [MATE('gear'), MATE('rack-pinion'), MATE('screw'), 'asm.mate.cam'],
        menu: [
          { ids: [MATE('gear'), MATE('rack-pinion'), MATE('screw')] },
          { title: 'Not enforced yet', ids: ['asm.mate.cam', 'asm.mate.path', 'asm.mate.symmetric'] },
        ],
      },
      whole('Edit', ['asm.mate.limits', 'asm.mate.edit', 'asm.mate.delete']),
    ],
  },
  {
    id: 'asm-motion',
    label: 'Motion',
    groups: [
      whole('Drive', ['asm.drive']),
      whole('Study', ['asm.motion-study', 'asm.explode', 'asm.motion-trace']),
    ],
  },
  {
    id: 'asm-check',
    label: 'Check',
    groups: [
      whole('Clearance', ['asm.clearance', 'asm.certify']),
      {
        label: 'Contact',
        shown: ['asm.contact.enable', 'asm.contact.new-set', 'asm.contact.disable'],
        menu: [{ ids: ['asm.contact.enable', 'asm.contact.new-set', 'asm.contact.edit-set', 'asm.contact.list-sets', 'asm.contact.disable'] }],
      },
      whole('Report', ['asm.bom', 'asm.mass']),
    ],
  },
]

/**
 * The Simulate workspace's tabs: a study as an analyst sets one up in any
 * FEA tool (SolidWorks Simulation, Fusion Simulation) -- the study type, the
 * set-up (supports, loads, material, contacts), the mesh, the run, the
 * results. Each built tool opens its step in the study's panel and does what
 * that step's button does. The kernel solves a linear static study on one
 * part; every other study type, load and result is greyed with the shared
 * reason.
 */
export const SIMULATE_TABS: readonly RibbonTab[] = [
  {
    id: 'sim-study',
    label: 'Study',
    groups: [
      {
        label: 'Study',
        shown: ['sim.study.static', 'sim.study.frequency', 'sim.study.buckling', 'sim.study.thermal', 'sim.study.fatigue', 'sim.study.drop', 'sim.study.nonlinear'],
        menu: [
          { ids: ['sim.study.static', 'sim.study.frequency', 'sim.study.buckling', 'sim.study.thermal'] },
          { title: 'More', ids: ['sim.study.fatigue', 'sim.study.drop', 'sim.study.nonlinear', 'sim.study.assembly'] },
        ],
      },
      whole('Part', ['sim.part']),
    ],
  },
  {
    id: 'sim-setup',
    label: 'Set up',
    groups: [
      {
        label: 'Supports',
        shown: ['sim.support.fixed', 'sim.support.bolted', 'sim.support.pin', 'sim.support.slider', 'sim.support.elastic', 'sim.support.symmetry'],
        menu: [
          { ids: ['sim.support.fixed', 'sim.support.bolted', 'sim.support.pin', 'sim.support.slider'] },
          { title: 'More', ids: ['sim.support.elastic', 'sim.support.symmetry', 'sim.support.displacement'] },
        ],
      },
      {
        label: 'Loads',
        shown: ['sim.load.force', 'sim.load.bearing', 'sim.load.pressure', 'sim.load.gravity', 'sim.load.torque', 'sim.load.remote'],
        menu: [
          { ids: ['sim.load.force', 'sim.load.bearing', 'sim.load.pressure', 'sim.load.torque', 'sim.load.remote'] },
          { title: 'Body loads', ids: ['sim.load.gravity', 'sim.load.centrifugal', 'sim.load.thermal'] },
        ],
      },
      whole('Material', ['sim.material']),
      whole('Contacts', ['sim.contact.bonded', 'sim.contact.touching']),
    ],
  },
  {
    id: 'sim-mesh',
    label: 'Mesh',
    groups: [
      whole('Mesh', ['sim.mesh.settings', 'sim.mesh.make', 'sim.mesh.quality']),
      whole('Control', ['sim.mesh.local', 'sim.mesh.refine']),
    ],
  },
  {
    id: 'sim-run',
    label: 'Run',
    groups: [whole('Run', ['sim.goal', 'sim.accuracy', 'sim.run'])],
  },
  {
    id: 'sim-results',
    label: 'Results',
    groups: [
      {
        label: 'Show',
        shown: ['sim.result.stress', 'sim.result.displacement', 'sim.result.deformed', 'sim.result.safety-factor', 'sim.result.strain'],
        menu: [{ ids: ['sim.result.stress', 'sim.result.displacement', 'sim.result.deformed', 'sim.result.safety-factor', 'sim.result.strain'] }],
      },
      whole('Explore', ['sim.result.probe', 'sim.result.animate', 'sim.assumptions']),
      whole('Report', ['sim.report', 'sim.export', 'sim.compare']),
      whole('Study', ['sim.change-setup']),
    ],
  },
]

const CHECK = (id: DfmCheck) => `dfm.check.${id}` as const

/**
 * The DFM workspace's tabs: the process, its checks, the review -- what a
 * manufacturing engineer expects of a DFM tool (DFMPro, DFMXpress). The
 * kernel's rule packs are six processes; each check on the Checks tab is one
 * or more of their rules (`lib/dfm-checks`) and shows its finding on the
 * part, or says which process checks it.
 */
export const DFM_TABS: readonly RibbonTab[] = [
  {
    id: 'dfm-process',
    label: 'Process',
    groups: [
      whole('Machining', ['dfm.process.cnc-milling', 'dfm.process.cnc-turning', 'dfm.process.cnc-5axis', 'dfm.process.edm']),
      whole('Moulding and casting', ['dfm.process.injection', 'dfm.process.casting', 'dfm.process.forging', 'dfm.process.extrusion']),
      whole('Sheet and fabrication', ['dfm.process.sheet-metal', 'dfm.process.laser', 'dfm.process.welding']),
      whole('3D printing', ['dfm.process.fdm', 'dfm.process.sla', 'dfm.process.sls', 'dfm.process.metal-am']),
      whole('Run', ['dfm.part', 'dfm.thresholds', 'dfm.run']),
    ],
  },
  {
    id: 'dfm-checks',
    label: 'Checks',
    groups: [
      {
        label: 'Moulding',
        shown: [CHECK('draft'), CHECK('undercut'), CHECK('side-action'), CHECK('trapped-core'), 'dfm.check.rib', 'dfm.check.boss'],
        menu: [{ ids: [CHECK('draft'), CHECK('undercut'), CHECK('side-action'), CHECK('trapped-core'), 'dfm.check.rib', 'dfm.check.boss'] }],
      },
      whole('Walls and corners', [CHECK('wall'), CHECK('sharp-corner'), CHECK('corner-radius')]),
      {
        label: 'Holes',
        shown: [CHECK('hole-depth'), CHECK('hole-size'), CHECK('drill-size'), CHECK('tool-access'), CHECK('blind-floor'), 'dfm.check.thread'],
        menu: [{ ids: [CHECK('hole-depth'), CHECK('hole-size'), CHECK('drill-size'), CHECK('tool-access'), CHECK('blind-floor'), 'dfm.check.thread'] }],
      },
      whole('Turning', [CHECK('turnable')]),
      whole('Printing', [CHECK('overhang'), CHECK('trapped-volume')]),
      whole('Sheet', [CHECK('bend-radius'), CHECK('hole-edge'), CHECK('flange'), CHECK('unfold')]),
    ],
  },
  {
    id: 'dfm-review',
    label: 'Review',
    groups: [
      whole('Findings', ['dfm.show-all', 'dfm.why']),
      whole('Report', ['dfm.report', 'dfm.cost', 'dfm.compare']),
    ],
  },
]

/** The tabs where you are: the sketch's own while sketching (nothing else
 *  runs then), each workspace's own in it (Drawing, Assembly, Simulate,
 *  DFM), the Part workspace's otherwise. */
export function ribbonTabs(context: Context): readonly RibbonTab[] {
  switch (context) {
    case 'sketch':
      return [SKETCH_TAB]
    case 'drawing':
      return DRAWING_TABS
    case 'assembly':
      return ASSEMBLY_TABS
    case 'simulate':
      return SIMULATE_TABS
    case 'dfm':
      return DFM_TABS
    default:
      return PART_TABS
  }
}

/** Every command a group's menu lists, in order. */
export function groupCommands(group: RibbonGroup): CommandId[] {
  return group.menu.flatMap((s) => [...s.ids])
}

/** A shorter name where the command's own label is too long for a ribbon
 *  button (its tooltip and the menus keep the full one). */
export const RIBBON_LABEL: Partial<Record<CommandId, string>> = {
  'sketch.new': 'New sketch',
  'model.press-pull': 'Press pull',
  'pattern.linear': 'Linear',
  'pattern.circular': 'Circular',
  'pattern.path': 'On path',
  'manage.parameters': 'Parameters',
  'manage.config-table': 'Config table',
  'construct.offset-plane': 'Offset',
  'construct.angle-plane': 'At angle',
  'construct.axis-edge': 'Edge axis',
  'construct.point-vertex': 'At vertex',
  'surface.extrude': 'Extrude',
  'surface.revolve': 'Revolve',
  'surface.sweep': 'Sweep',
  'surface.loft': 'Loft',
  'surface.boundary': 'Boundary',
  'surface.offset': 'Offset',
  'surface.trim': 'Trim',
  'surface.extend': 'Extend',
  'surface.reverse-normal': 'Reverse',
  'surface.match': 'Match',
  'surface.weld-forms': 'Weld forms',
  'surface.reduce-mesh': 'Reduce',
  'surface.convert-mesh': 'Convert',
  'file.import-step': 'STEP',
  'file.export.stl': 'Save as mesh',
  'insert.mesh': 'Mesh',
  'insert.point-cloud': 'Point cloud',
  'insert.design': 'Design',
  'insert.pcb': 'PCB',
  'insert.dxf': 'DXF',
  'insert.svg': 'SVG',
  'insert.airfoil': 'Airfoil',
  'insert.fastener': 'Fastener',
  'insert.standard-parts': 'Parts',
  'insert.part-size': 'Part size',
  'insert.gear': 'Gear',
  'insert.pulley': 'Pulley',
  'insert.part': 'Part',
  'insert.update-links': 'Update',
  'inspect.measure': 'Measure',
  'inspect.section': 'Section',
  'inspect.mass': 'Mass',
  'inspect.distance': 'Distance',
  'inspect.dimensions': 'Dimensions',
  'inspect.interference': 'Interference',
  'inspect.draft-analysis': 'Draft',
  'inspect.access': 'Access',
  'inspect.check-contact': 'Contact',
  'inspect.overhang': 'Overhang',
  'inspect.thickness': 'Thickness',
  'inspect.compare': 'Compare',
  'inspect.bom': 'BOM',
  'inspect.curvature-map': 'Curvature',
  'inspect.curvature-comb': 'Comb',
  'inspect.min-radius': 'Min radius',
  'inspect.continuity': 'Continuity',
  'inspect.play-history': 'Play',
  'inspect.dependents': 'Dependents',
  'annotate.plane': 'Plane',
  'annotate.dimension': 'Dimension',
  'annotate.gdt': 'GD&T',
  'annotate.datum': 'Datum',
  'manage.parameter-graph': 'Graph',
  'manage.move-parameter': 'Move',
  'manage.import-parameters': 'Import',
  'manage.export-parameters': 'Export',
  'manage.config-rules': 'Rules',
  'manage.config-preview': 'Preview',
  'manage.material': 'Material',
  'manage.validate-material': 'Validate',
  'manage.local-library': 'Library',
  'manage.export-library': 'Export library',
  'manage.apply-library': 'Apply entry',
  'manage.sheet-rules': 'Sheet metal',
  'manage.plastic-rules': 'Plastic',
  'manage.assign-plastic': 'Assign',
  'manage.restore-checkpoint': 'Restore',
  'view.restore-named': 'Restore view',
  'view.save-named': 'Save view',
  'view.fit': 'Fit',
  'view.isometric': 'Home',
  'view.orbit': 'Orbit',
  'view.front': 'Front',
  'view.back': 'Back',
  'view.left': 'Left',
  'view.right': 'Right',
  'view.top': 'Top',
  'view.bottom': 'Bottom',
  'view.focus': 'Frame',
  'view.visual-style': 'Style',
  'view.grid': 'Grid',
  'view.ground-shadow': 'Shadow',
  'pick.part': 'Part',
  'pick.face': 'Face',
  'pick.edge': 'Edge',
  'pick.vertex': 'Vertex',
  'view.box-select': 'Box',
  'view.lasso-select': 'Lasso',
  'sheet.path-flange': 'Path',
  'sheet.convert': 'Convert',
  'sheet.corner-join': 'Corner',
  'sheet.export-dxf': 'DXF',
  'weld.frame-member': 'Member',
  'weld.plate': 'Plate',
  'weld.endplate': 'Endplate',
  'weld.rotate-member': 'Rotate',
  'sketch.draw.arc3': 'Arc',
  'sketch.draw.xline': 'X-lines',
  'sketch.dimension': 'Dimension',
  'sketch.offset': 'Offset',
  'sketch.modify.fillet': 'Fillet',
  'sketch.modify.chamfer': 'Chamfer',
  'sketch.modify.mirror': 'Mirror',
  'sketch.modify.circular-pattern': 'Circular',
  'sketch.linear-pattern': 'Linear',
  'sketch.modify.move': 'Move',
  'sketch.constrain.horizontal': 'Horizontal',
  'sketch.constrain.vertical': 'Vertical',
  'sketch.constrain.perpendicular': 'Perpendicular',
  'sketch.ref.include-3d': 'Include 3D',
  'sketch.ref.intersection-curve': 'Section',
  'sketch.report': 'Report',
  'sketch.select': 'Select',
  'sketch.construction': 'Construction',
  'sketch.delete': 'Delete',
  'sketch.undo': 'Undo',
  'sketch.finish': 'Finish',
  'sketch.cancel': 'Cancel',
  'drawing.view.base': 'Base',
  'drawing.view.top': 'Top',
  'drawing.view.right': 'Right',
  'drawing.view.isometric': 'Pictorial',
  'drawing.view.section': 'Section',
  'drawing.view.detail': 'Detail',
  'drawing.view.auxiliary': 'Auxiliary',
  'drawing.view.break': 'Break',
  'drawing.view.move': 'Move',
  'drawing.view.align': 'Align',
  'drawing.view.scale': 'Scale',
  'drawing.view.hidden-lines': 'Hidden lines',
  'drawing.view.rotate': 'Rotate',
  'drawing.view.delete': 'Delete',
  'drawing.sheet.size': 'Size',
  'drawing.sheet.first-angle': '1st angle',
  'drawing.sheet.third-angle': '3rd angle',
  'drawing.sheet.border': 'Border',
  'drawing.dimension.add': 'Dimension',
  'drawing.dimension.round': 'Ø / R',
  'drawing.dimension.angle': 'Angle',
  'drawing.dimension.hole': 'Hole',
  'drawing.dimension.chamfer': 'Chamfer',
  'drawing.dimension.chain': 'Chain',
  'drawing.dimension.baseline': 'Baseline',
  'drawing.dimension.ordinate': 'Ordinate',
  'drawing.annotate.tolerance': 'Tolerance',
  'drawing.annotate.text': 'Text',
  'drawing.annotate.move': 'Move',
  'drawing.dimension.change-part': 'Change part',
  'drawing.dimension.restore': 'Restore',
  'drawing.dimension.count': 'Count',
  'drawing.revision-cloud': 'Cloud',
  'drawing.symbol.centre-mark': 'Centre mark',
  'drawing.symbol.centre-line': 'Centre line',
  'drawing.symbol.gdt': 'GD&T',
  'drawing.symbol.datum': 'Datum',
  'drawing.symbol.datum-target': 'Target',
  'drawing.symbol.surface': 'Surface',
  'drawing.symbol.weld': 'Weld',
  'drawing.tidy.dimensions': 'Tidy',
  'drawing.tidy.align': 'Align',
  'drawing.tidy.space': 'Space',
  'drawing.measure.distance': 'Distance',
  'drawing.measure.angle': 'Angle',
  'drawing.measure.radius': 'Radius',
  'drawing.measure.paper': 'On paper',
  'drawing.table.bom': 'BOM',
  'drawing.table.auto-balloon': 'Auto balloon',
  'drawing.table.renumber': 'Renumber',
  'drawing.table.hole': 'Hole table',
  'drawing.table.revision': 'Revisions',
  'drawing.table.general': 'Table',
  'drawing.table.bend': 'Bend',
  'drawing.table.thread': 'Thread',
  'drawing.table.location': 'Location',
  'drawing.table.edit': 'Edit',
  'drawing.update': 'Update',
  'drawing.check': 'Check',
  'drawing.compare': 'Compare',
  'drawing.replace-model': 'Replace',
  'drawing.revision': 'Revision',
  'drawing.revision-tag': 'Tag',
  'drawing.export.pdf': 'PDF',
  'drawing.export.dxf': 'DXF',
  'drawing.export.svg': 'SVG',
  'asm.new': 'New',
  'asm.add-part': 'Add part',
  'asm.remove-part': 'Remove',
  'asm.insert-design': 'Design',
  'asm.standard-parts': 'Standard',
  'asm.new-component': 'New part',
  'asm.pattern': 'Pattern',
  'asm.mirror': 'Mirror',
  'asm.replace': 'Replace',
  'asm.move': 'Move',
  'asm.rotate': 'Rotate',
  'asm.capture-position': 'Capture',
  'asm.revert-position': 'Revert',
  'asm.solve': 'Solve',
  'asm.dof': 'Freedom',
  'asm.mate.fastened': 'Fastened',
  'asm.mate.revolute': 'Revolute',
  'asm.mate.slider': 'Slider',
  'asm.mate.cylindrical': 'Cylindrical',
  'asm.mate.planar': 'Planar',
  'asm.mate.ball': 'Ball',
  'asm.mate.pin-slot': 'Pin slot',
  'asm.mate.distance': 'Distance',
  'asm.mate.angle': 'Angle',
  'asm.mate.parallel': 'Parallel',
  'asm.mate.tangent': 'Tangent',
  'asm.mate.gear': 'Gear',
  'asm.mate.rack-pinion': 'Rack',
  'asm.mate.screw': 'Screw',
  'asm.mate.limits': 'Limits',
  'asm.mate.edit': 'Edit',
  'asm.mate.delete': 'Delete',
  'asm.drive': 'Drive',
  'asm.motion-study': 'Motion',
  'asm.explode': 'Explode',
  'asm.motion-trace': 'Trace',
  'asm.clearance': 'Clearance',
  'asm.certify': 'Certify',
  'asm.contact.enable': 'Enable',
  'asm.contact.new-set': 'New set',
  'asm.contact.disable': 'Disable',
  'asm.bom': 'BOM',
  'asm.mass': 'Mass',
  'sim.study.static': 'Static',
  'sim.study.frequency': 'Frequency',
  'sim.study.drop': 'Drop test',
  'sim.part': 'Part',
  'sim.support.fixed': 'Fixed',
  'sim.support.pin': 'Pin',
  'sim.support.slider': 'Slider',
  'sim.support.elastic': 'Elastic',
  'sim.load.bearing': 'Bearing',
  'sim.load.remote': 'Remote',
  'sim.contact.bonded': 'Bonded',
  'sim.contact.touching': 'Contact',
  'sim.mesh.settings': 'Settings',
  'sim.mesh.make': 'Make mesh',
  'sim.mesh.quality': 'Quality',
  'sim.mesh.local': 'Finer here',
  'sim.mesh.refine': 'Refine',
  'sim.goal': 'Goal',
  'sim.run': 'Run',
  'sim.result.stress': 'Stress',
  'sim.result.displacement': 'Displacement',
  'sim.result.deformed': 'Bent shape',
  'sim.result.safety-factor': 'Safety factor',
  'sim.report': 'Report',
  'sim.export': 'Export',
  'sim.compare': 'Compare',
  'sim.change-setup': 'Change set-up',
  'dfm.process.cnc-milling': 'Milling',
  'dfm.process.cnc-turning': 'Turning',
  'dfm.process.cnc-5axis': '5-axis',
  'dfm.process.edm': 'EDM',
  'dfm.process.injection': 'Moulding',
  'dfm.process.casting': 'Casting',
  'dfm.process.sheet-metal': 'Sheet metal',
  'dfm.process.laser': 'Laser',
  'dfm.process.fdm': 'FDM',
  'dfm.process.sla': 'SLA',
  'dfm.process.sls': 'SLS',
  'dfm.process.metal-am': 'Metal',
  'dfm.part': 'Part',
  'dfm.thresholds': 'Limits',
  'dfm.run': 'Run',
  'dfm.check.side-action': 'Side action',
  'dfm.check.trapped-core': 'Trapped core',
  'dfm.check.rib': 'Ribs',
  'dfm.check.boss': 'Bosses',
  'dfm.check.wall': 'Walls',
  'dfm.check.sharp-corner': 'Sharp corners',
  'dfm.check.corner-radius': 'Corner radius',
  'dfm.check.hole-depth': 'Hole depth',
  'dfm.check.hole-size': 'Small holes',
  'dfm.check.drill-size': 'Drill sizes',
  'dfm.check.blind-floor': 'Blind floor',
  'dfm.check.turnable': 'Turnable',
  'dfm.check.trapped-volume': 'Trapped volume',
  'dfm.check.bend-radius': 'Bend radius',
  'dfm.check.hole-edge': 'Hole to edge',
  'dfm.check.flange': 'Flange',
  'dfm.check.unfold': 'Unfold',
  'dfm.show-all': 'Show all',
  'dfm.why': 'Why',
  'dfm.report': 'Report',
  'dfm.cost': 'Cost',
  'dfm.compare': 'Compare',
}
