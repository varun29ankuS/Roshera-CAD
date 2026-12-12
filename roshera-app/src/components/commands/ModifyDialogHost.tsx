/**
 * The modify tool panel (fillet, its variants, chamfer, shell), mounted once
 * for the app. The registry's `model.fillet` and the rest open it
 * (stores/modify-dialog-store); Apply sends the kernel request.
 */

import { ModifyDialog, type ModifyApplyPayload } from '@/components/panels/ModifyDialog'
import { useModifyDialogStore } from '@/stores/modify-dialog-store'
import {
  sendDirectChamfer,
  sendDirectFillet,
  sendDirectFilletLinear,
  sendDirectFilletStations,
  sendDirectFilletVariable,
  sendDirectShell,
} from '@/lib/model-actions'

function apply(payload: ModifyApplyPayload): void {
  switch (payload.mode) {
    case 'fillet':
      void sendDirectFillet(payload.value)
      break
    case 'fillet-variable':
      void sendDirectFilletVariable(payload.radii)
      break
    case 'fillet-linear':
      void sendDirectFilletLinear(payload.start, payload.end)
      break
    case 'fillet-stations':
      void sendDirectFilletStations(payload.samples)
      break
    case 'chamfer':
      void sendDirectChamfer(payload.value)
      break
    case 'shell':
      void sendDirectShell(payload.value)
      break
  }
}

export function ModifyDialogHost() {
  const mode = useModifyDialogStore((s) => s.mode)
  const close = useModifyDialogStore((s) => s.close)
  return (
    <ModifyDialog
      open={mode !== null}
      mode={mode}
      onOpenChange={(next) => {
        if (!next) close()
      }}
      onApply={apply}
    />
  )
}
