/**
 * The finished sketches of the part as it is (GET /api/timeline/sketches),
 * reloaded whenever the history changes -- an operation, an undo or redo, a
 * document switch: the chapters reload on exactly those, so this follows
 * them. The browser and the view read the same list (one request between
 * them, `lib/shared-fetch.ts`), so they never disagree about which sketches
 * there are.
 */
import { useEffect, useRef, useState } from 'react'
import { csketchApi, type FinishedSketch } from '@/lib/csketch-api'
import { useChapters } from '@/hooks/use-chapters'
import { isCurrentScope, scopeToken } from '@/lib/document-scope'
import { createCoalescer } from '@/lib/shared-fetch'
import { useDocumentStore } from '@/stores/document-store'

const shareSketches = createCoalescer<{ sketches: FinishedSketch[] }>()

export function useFinishedSketches(): FinishedSketch[] {
  const { chapters } = useChapters()
  const documentEpoch = useDocumentStore((s) => s.epoch)
  const [list, setList] = useState<FinishedSketch[]>([])
  const request = useRef(0)

  // Another document: its sketches go at once, never shown under a new tab.
  const [shownEpoch, setShownEpoch] = useState(documentEpoch)
  if (shownEpoch !== documentEpoch) {
    setShownEpoch(documentEpoch)
    setList([])
  }

  useEffect(() => {
    const id = ++request.current
    const token = scopeToken()
    const changedAt = performance.now()
    shareSketches(`${token.generation}`, changedAt, () => csketchApi.sketches())
      .then((r) => {
        if (id !== request.current || !isCurrentScope(token)) return
        setList(Array.isArray(r.sketches) ? r.sketches : [])
      })
      .catch(() => {
        // Unreadable: keep the last list rather than make sketches vanish.
      })
  }, [chapters, documentEpoch])

  return list
}
