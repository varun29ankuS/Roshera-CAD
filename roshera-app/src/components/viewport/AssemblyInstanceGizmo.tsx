/**
 * Move and Rotate a placed part by hand, in the Assembly workspace.
 *
 * The parts of the certified assembly are drawn as instances (`asmi:` ids,
 * `SceneObjects`); until now nothing could move one by hand -- the older
 * gizmo (`AssemblyTransformGizmo`) serves only the retiring `/api/assemblies`
 * store (`.scratch-solidcraft/parity-per-screen.md`, Findings). This one
 * follows the move tool (Move / Rotate on the ribbon, G / R): select one
 * placed part, drag the handle, and on release its whole pose is committed
 * with `PATCH /api/assembly/{id}/instance/{iid}`.
 *
 *  - Clearance and the certificate are answered for the mates-solved pose
 *    (the kernel solves before it checks), so only a part that pose leaves
 *    room for gets a handle (`lib/assembly-tools` placedRole): not the
 *    ground (the first placed, the solver's default), not a part its mates
 *    hold. A part with mates that leave it free is solved again on release,
 *    so what is on screen is what the check will judge; a part with no
 *    mates stays where it is put. The ribbon says why when there is none.
 *  - A move the kernel refuses puts the part back where it was.
 *  - The clearance answer was for where the part was: it is cleared, and
 *    the Blackboard says what happened.
 */

import { useEffect, useMemo, useRef } from 'react'
import { TransformControls } from '@react-three/drei'
import { invalidate, useThree } from '@react-three/fiber'
import type { Object3D } from 'three'
import { useSceneStore } from '@/stores/scene-store'
import { useDocModeStore } from '@/stores/doc-mode-store'
import { useAssemblyDocStore } from '@/stores/assembly-doc-store'
import { useBlackboardStore } from '@/stores/blackboard-store'
import { INSTANCE_PREFIX, placedRole, selectedInstance } from '@/lib/assembly-tools'
import { solveAssembly, transformInstance } from '@/lib/assembly-doc'
import { composeRowMajor } from '@/lib/assembly-api'

type Pose = { position: [number, number, number]; quaternion: [number, number, number, number] }

const poseOf = (o: Object3D): Pose => ({
  position: [o.position.x, o.position.y, o.position.z],
  quaternion: [o.quaternion.x, o.quaternion.y, o.quaternion.z, o.quaternion.w],
})

export function AssemblyInstanceGizmo() {
  const mode = useDocModeStore((s) => s.mode)
  const selectedIds = useSceneStore((s) => s.selectedIds)
  const activeTool = useSceneStore((s) => s.activeTool)
  const selectionMode = useSceneStore((s) => s.selectionMode)
  const transformSpace = useSceneStore((s) => s.transformSpace)
  const assemblyId = useAssemblyDocStore((s) => s.activeId)
  const summary = useAssemblyDocStore((s) => s.summary)
  const dof = useAssemblyDocStore((s) => s.dof)
  const { scene } = useThree()
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const controlsRef = useRef<any>(null)
  const startRef = useRef<Pose | null>(null)

  const instance = mode === 'assembly' ? selectedInstance(selectedIds, summary) : null
  const role = placedRole(instance, summary?.mates ?? [], dof)
  const handleOn = (role === 'mated' || role === 'free') && selectionMode === 'object' && (activeTool === 'translate' || activeTool === 'rotate')
  const instanceId = instance?.id ?? null
  const instanceName = instance?.name ?? 'the part'
  const mated = role === 'mated'
  const sceneId = instanceId ? `${INSTANCE_PREFIX}${instanceId}` : null

  const target = useMemo((): Object3D | null => {
    // The instance's mesh is re-made when its pose changes (a new summary):
    // look again then.
    if (!handleOn || !sceneId || !summary) return null
    let found: Object3D | null = null
    scene.traverse((child) => {
      if (child.userData?.cadObjectId === sceneId) found = child
    })
    return found
  }, [handleOn, sceneId, scene, summary])

  useEffect(() => {
    const controls = controlsRef.current
    if (!controls || !target || !instanceId || !assemblyId) return
    const onDown = () => {
      startRef.current = poseOf(target)
    }
    const onUp = async () => {
      const start = startRef.current
      startRef.current = null
      const now = poseOf(target)
      if (start && start.position.every((v, i) => v === now.position[i]) && start.quaternion.every((v, i) => v === now.quaternion[i])) return
      const matrix = composeRowMajor(now.position, now.quaternion, [target.scale.x, target.scale.y, target.scale.z])
      const docs = useAssemblyDocStore.getState()
      try {
        await transformInstance(assemblyId, instanceId, matrix)
        // A part with mates is solved again from where it was put: it keeps
        // what its mates leave free, and the screen shows the pose the
        // clearance check will judge.
        if (mated) await solveAssembly(assemblyId)
        docs.forgetCheck()
        await docs.reload()
        useBlackboardStore
          .getState()
          .addLine(
            mated
              ? `Moved ${instanceName} by hand, then solved its mates: it keeps only the motion they leave free. Run Clearance for the new place.`
              : `Moved ${instanceName} by hand (it has no mates). Run Clearance for the new place.`,
            'system',
          )
      } catch (e) {
        // Refused: back to where the kernel holds it.
        if (start) {
          target.position.set(...start.position)
          target.quaternion.set(...start.quaternion)
          invalidate()
        }
        docs.setError(e instanceof Error ? e.message : String(e))
      }
    }
    controls.addEventListener('mouseDown', onDown)
    controls.addEventListener('mouseUp', onUp)
    return () => {
      controls.removeEventListener('mouseDown', onDown)
      controls.removeEventListener('mouseUp', onUp)
    }
  }, [target, instanceId, instanceName, mated, assemblyId])

  if (!handleOn || !target) return null
  return <TransformControls ref={controlsRef} object={target} mode={activeTool === 'rotate' ? 'rotate' : 'translate'} space={transformSpace} size={0.9} />
}
