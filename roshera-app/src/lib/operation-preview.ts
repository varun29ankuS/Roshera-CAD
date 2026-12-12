/**
 * What a modelling operation would make, without making it: its commit body
 * (`lib/operation-bodies`) sent to `POST /api/geometry/preview`, which runs
 * the same kernel step on a snapshot of the model and restores it.
 *
 * A refusal is the kernel's reason, thrown so the tool panel shows it -- the
 * same reason OK would get (SolidCraft: when the inputs make the feature
 * fail, nothing is previewed and the error shows in the dialog).
 */

const API_BASE = `${import.meta.env.VITE_API_URL || ''}/api`
import { previewBody, type PREVIEW_OP } from '@/lib/operation-bodies'
import type { PreviewMesh } from '@/lib/face-extrude'

export async function previewOperation(
  op: (typeof PREVIEW_OP)[keyof typeof PREVIEW_OP],
  body: object,
  signal?: AbortSignal,
): Promise<PreviewMesh | null> {
  const resp = await fetch(`${API_BASE}/geometry/preview`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(previewBody(op, body)),
    signal,
  })
  const data = (await resp.json().catch(() => ({}))) as { mesh?: Partial<PreviewMesh>; message?: string; error?: string }
  if (!resp.ok) throw new Error(data.message || data.error || `Preview refused (HTTP ${resp.status})`)
  const m = data.mesh
  if (!m || !Array.isArray(m.vertices) || !Array.isArray(m.indices) || !Array.isArray(m.normals) || m.indices.length === 0) return null
  return { vertices: m.vertices, indices: m.indices, normals: m.normals }
}
