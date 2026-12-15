/* eslint-disable react-refresh/only-export-components -- a component and the hooks every generated surface shares. */
/**
 * What every generated surface (the ribbon, the workspace rail, menus)
 * shares: a command's icon, the app state its availability reads -- kept
 * live, so a tool greys out or comes back the moment the selection, the
 * workspace or the sketch changes -- and whether a mode command is the one
 * in force (Pick: Face, the Move tool, the grid shown).
 */

import { toolIcon, uiIcon, type IconProps } from '@/components/ui/icons'
import * as SketchIcons from '@/components/sketch/sketch-icons'
import { appState } from '@/lib/commands/app'
import type { AppState, CommandId } from '@/lib/commands/catalog'
import { COMMAND_ICONS, type IconRef } from '@/lib/commands/icons'
import { commandOfTool } from '@/lib/commands/tool-commands'
import { useToolStore } from '@/stores/tool-store'
import { SKETCH_GLYPHS } from '@/lib/sketch-glyphs'
import { MODEL_GLYPHS } from '@/lib/model-glyphs'
import { TOOL_GLYPHS } from '@/lib/tool-glyphs'
import type { ComponentType } from 'react'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { useSceneStore } from '@/stores/scene-store'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { useDrawingSheetStore } from '@/stores/drawing-sheet-store'
import { DFM_CHECK_TOOLS, DFM_PROCESS_TOOLS, DRAWING_DIMENSIONS, DRAWING_MEASURES } from '@/lib/commands/catalog'
import { useAssemblyDocStore } from '@/stores/assembly-doc-store'
import { mateToolOf, useAssemblyToolsStore } from '@/stores/assembly-tools-store'
import { useSimStore } from '@/stores/sim-store'
import { useSimToolsStore } from '@/stores/sim-tools-store'
import { useDfmStore } from '@/stores/dfm-store'
import { useDfmToolsStore } from '@/stores/dfm-tools-store'
import { rulesOf } from '@/lib/dfm-checks'

/** Every command's icon component, made once: `toolIcon` / `uiIcon` build a
 *  component per call, and one built during render would remount each time. */
const ICON_OF = Object.fromEntries(
  (Object.entries(COMMAND_ICONS) as [CommandId, IconRef][]).map(([id, ref]): [CommandId, ComponentType<IconProps>] => {
    if ('flat' in ref || 'solid' in ref || 'glyph' in ref) {
      // Our own drawn glyphs (constants, never user text), drawn inline.
      const inner = 'flat' in ref ? SKETCH_GLYPHS[ref.flat] : 'solid' in ref ? MODEL_GLYPHS[ref.solid] : TOOL_GLYPHS[ref.glyph]
      return [
        id,
        ({ size = 24 }: IconProps) => (
          <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true" className="shrink-0" dangerouslySetInnerHTML={{ __html: inner }} />
        ),
      ]
    }
    if ('sketch' in ref) {
      const Sketch = SketchIcons[ref.sketch]
      return [id, ({ size }: IconProps) => <Sketch size={typeof size === 'number' ? size : undefined} />]
    }
    return [id, 'tool' in ref ? toolIcon(ref.tool) : uiIcon(ref.ui)]
  }),
) as Record<CommandId, ComponentType<IconProps>>

/** A command's icon, at `size` CSS pixels. */
export function CommandIcon({ id, ...props }: { id: CommandId } & IconProps) {
  const Icon = ICON_OF[id]
  return <Icon {...props} />
}

/** The app state the availability rules read, re-read whenever what they
 *  read changes. */
export function useAppState(): AppState {
  useSceneStore((s) => s.selectedIds)
  useSceneStore((s) => s.subElementSelections)
  useSceneStore((s) => s.objectOrder)
  useSceneStore((s) => s.sketch.active)
  useDocModeStore((s) => s.mode)
  useSketchBench((s) => s.sketchId)
  useSketchBench((s) => s.selection)
  useSketchBench((s) => s.selectedConstraint)
  useSketchBench((s) => s.history)
  useSketchBench((s) => s.summary)
  useSketchBench((s) => s.busy)
  useDrawingSheetStore((s) => s.sheet)
  useDrawingSheetStore((s) => s.handlers)
  // The Assembly, Simulate and DFM workspaces' tools.
  useAssemblyDocStore((s) => s.summary)
  useAssemblyDocStore((s) => s.dof)
  useAssemblyToolsStore((s) => s.handlers)
  useSimStore((s) => s.objectId)
  useSimStore((s) => s.mesh)
  useSimStore((s) => s.setup)
  useSimStore((s) => s.report)
  useSimToolsStore((s) => s.busy)
  useDfmStore((s) => s.report)
  useDfmStore((s) => s.objectId)
  useDfmStore((s) => s.focusRule)
  useDfmToolsStore((s) => s.partId)
  useDfmToolsStore((s) => s.running)
  useDfmToolsStore((s) => s.settingsOk)
  return appState()
}

/** Whether a mode command is the one in force (it shows pressed). */
export function useCommandOn(): (id: CommandId) => boolean {
  const pick = useSceneStore((s) => s.selectionMode)
  const tool = useSceneStore((s) => s.activeTool)
  const grid = useSceneStore((s) => s.gridSettings.visible)
  const section = useSceneStore((s) => s.sectionView.enabled)
  const mode = useDocModeStore((s) => s.mode ?? 'part')
  const benchTool = useSketchBench((s) => s.tool)
  const benchAction = useSketchBench((s) => s.action)
  const sheetTool = useDrawingSheetStore((s) => s.tool)
  const sheet = useDrawingSheetStore((s) => s.sheet)
  const sizeOpen = useDrawingSheetStore((s) => s.sizeOpen)
  const mateTool = useAssemblyToolsStore((s) => mateToolOf(s.mate))
  const drive = useAssemblyToolsStore((s) => s.drive)
  const simShown = useSimStore((s) => (s.report ? s.shown : null))
  const simDeformed = useSimStore((s) => s.report !== null && s.deformed)
  const refine = useSimStore((s) => s.setup.refineAtPeak)
  const pack = useDfmToolsStore((s) => s.pack)
  const focusRule = useDfmStore((s) => s.focusRule)
  const playing = useDfmStore((s) => s.playingRule !== null)
  // The tool whose panel is open shows its button pressed until it is done
  // (Varun 2026-12-15: "whats the visual feedback for the user?").
  const openToolId = useToolStore((s) => s.id)
  return (id) => {
    if (commandOfTool(openToolId) === id) return true
    if (id.startsWith('asm.')) {
      if (id.startsWith('asm.mate.')) return mateTool !== null && id === `asm.mate.${mateTool}`
      if (id === 'asm.move') return tool === 'translate'
      if (id === 'asm.rotate') return tool === 'rotate'
      return id === 'asm.drive' && drive
    }
    if (id.startsWith('sim.')) {
      if (id === 'sim.result.stress') return simShown === 'stress'
      if (id === 'sim.result.displacement') return simShown === 'displacement'
      if (id === 'sim.result.deformed') return simDeformed
      return id === 'sim.mesh.refine' && refine
    }
    if (id.startsWith('dfm.')) {
      const process = DFM_PROCESS_TOOLS.find(([p]) => p === id)
      if (process) return pack === process[1]
      const check = DFM_CHECK_TOOLS.find(([c]) => c === id)
      if (check) return focusRule !== null && rulesOf(check[2]).includes(focusRule)
      return id === 'dfm.why' && playing
    }
    if (id.startsWith('drawing.')) {
      const measure = DRAWING_MEASURES.find(([m]) => m === id)
      if (measure) return sheetTool?.kind === 'measure' && sheetTool.mode === measure[1]
      const dimension = DRAWING_DIMENSIONS.find(([d]) => d === id)
      if (dimension) return sheetTool?.kind === 'dimension' && sheetTool.mode === dimension[1]
      if (id === 'drawing.sheet.first-angle') return sheet?.projection === 'first'
      if (id === 'drawing.sheet.third-angle') return sheet?.projection === 'third'
      if (id === 'drawing.sheet.title-block') return sheet?.titleBlockOpen === true
      if (id === 'drawing.sheet.size') return sizeOpen
      return false
    }
    if (id.startsWith('sketch.draw.') || id.startsWith('sketch.modify.')) return benchTool === id.slice(id.indexOf('.', 7) + 1)
    switch (id) {
      case 'sketch.dimension':
        return benchTool === 'dimension'
      case 'sketch.select':
        return benchTool === 'select'
      case 'sketch.offset':
        return benchAction === 'offset'
      case 'sketch.linear-pattern':
        return benchAction === 'linear-pattern'
      case 'pick.part':
        return pick === 'object'
      case 'pick.face':
        return pick === 'face'
      case 'pick.edge':
        return pick === 'edge'
      case 'pick.vertex':
        return pick === 'vertex'
      case 'tool.select':
        return tool === 'select'
      case 'tool.move':
        return tool === 'translate'
      case 'tool.rotate':
        return tool === 'rotate'
      case 'view.grid':
        return grid
      case 'inspect.section':
        return section
      default:
        return id === `workspace.${mode}`
    }
  }
}
