/**
 * The timeline's rows: chapters (GET /api/timeline/chapters/{branch}).
 *
 * A chapter is one engineering feature, the way a CAD feature tree reads --
 * grouped by the kernel from its recorded steps (a cutter + the subtract that
 * consumes it = one Hole; repeats at regular positions = one Pattern). Each
 * carries its verdict, who made it, and the step after which the part shows
 * it (`anchor`), which is what the film strip pictures
 * (GET /api/timeline/frame/{branch}/{seq}/picture).
 */
import type { ToolIcons } from '@/components/ui/icons'

const API_HOST: string =
  (import.meta as { env?: { VITE_API_URL?: string } }).env?.VITE_API_URL ?? ''

export interface ChapterRefusal {
  sequence: number
  kind: string
  status: string
  reason?: string
}

export interface Chapter {
  /** What the feature is: hole, revolve, box, pattern, ... (the icon key). */
  kind: string
  /** The engineer's name for it, when one was recorded. */
  name: string | null
  /** Every recorded step in this chapter. */
  events: number[]
  /** The step after which the part shows this feature. */
  anchor: number
  /** Every step re-measured sound by the kernel. */
  sound: boolean
  /** The steps that are not, each with the kernel's own status and reason. */
  refusals: ChapterRefusal[]
  author: 'user' | 'agent' | 'system'
  author_detail: { kind: string; name?: string; model?: string }
  /** What an agent said it was doing, when it said. */
  intent: string | null
  /** A pattern's instances. */
  instances: Chapter[]
  /** The part (live kernel solid id) this feature ended up in, when it
   *  stands now; null when it made no solid or its part is gone. */
  part?: number | null
  /** The sketch this feature was made from (session `sketch_id` or
   *  constrained `csketch_id`); the tree nests that sketch under it. */
  sketch?: string | null
}

/** Which feature each sketch belongs to (Extrude1 > Sketch1, as every CAD
 *  tree nests it), keyed by the feature's anchor step.
 *
 *  The kernel names the sketch on the chapter (`sketch`). History recorded
 *  before that is linked through the body the sketch made (`bodies`: the
 *  sketch id an extruded body carries, and that body's solid): it goes to the
 *  first sketch feature (extrude / revolve / cut / boss) of the part that body
 *  ended up in, that has no sketch yet. A sketch is owned once; the rest are
 *  `loose` (drawn, not yet used by a feature). */
export function sketchOwners(
  chapters: Chapter[],
  sketchIds: string[],
  bodies: { sketchId: string; solidId: number }[],
): { owner: Map<number, string>; loose: string[] } {
  const known = new Set(sketchIds)
  const owner = new Map<number, string>()
  const claimed = new Set<string>()
  const walk = (cs: Chapter[], f: (c: Chapter) => void) =>
    cs.forEach((c) => {
      f(c)
      walk(c.instances, f)
    })
  walk(chapters, (c) => {
    if (c.sketch && known.has(c.sketch) && !claimed.has(c.sketch)) {
      owner.set(c.anchor, c.sketch)
      claimed.add(c.sketch)
    }
  })
  const sketchFeature = (k: string) => k === 'extrude' || k === 'revolve' || k === 'cut' || k === 'boss'
  for (const b of bodies) {
    if (!known.has(b.sketchId) || claimed.has(b.sketchId)) continue
    const c = chapters.find(
      (ch) => sketchFeature(ch.kind) && ch.part === b.solidId && !ch.sketch && !owner.has(ch.anchor),
    )
    if (c) {
      owner.set(c.anchor, b.sketchId)
      claimed.add(b.sketchId)
    }
  }
  return { owner, loose: sketchIds.filter((id) => !claimed.has(id)) }
}

/** A part as the one tree lists it. */
export interface TreePart {
  /** The scene id (selection, visibility). */
  id: string
  /** The kernel solid id the history names. */
  solidId: number
  name: string
}

/** One tree for parts and features (Varun 2026-11-14): each part with the
 *  features that ended up in it, in build order; parts are ordered by their
 *  first feature, parts with none after them, then the features that are
 *  in no standing part. */
export function groupByPart(
  chapters: Chapter[],
  parts: TreePart[],
): { part: TreePart | null; features: Chapter[] }[] {
  const ordered = [...chapters].sort((a, b) => a.anchor - b.anchor)
  const bySolid = new Map(parts.map((p) => [p.solidId, p]))
  const groups = new Map<number, { part: TreePart; features: Chapter[] }>()
  const loose: Chapter[] = []
  for (const c of ordered) {
    const part = c.part != null ? bySolid.get(c.part) : undefined
    if (!part) {
      loose.push(c)
      continue
    }
    const g = groups.get(part.solidId) ?? { part, features: [] }
    g.features.push(c)
    groups.set(part.solidId, g)
  }
  const out: { part: TreePart | null; features: Chapter[] }[] = [...groups.values()]
  for (const p of parts) if (!groups.has(p.solidId)) out.push({ part: p, features: [] })
  if (loose.length > 0) out.push({ part: null, features: loose })
  return out
}

export interface ChaptersResponse {
  branch: string
  chapters: Chapter[]
  is_sound: boolean
}

export async function fetchChapters(branch = 'main'): Promise<ChaptersResponse> {
  const r = await fetch(`${API_HOST}/api/timeline/chapters/${encodeURIComponent(branch)}`)
  if (!r.ok) throw new Error(`chapters: HTTP ${r.status}`)
  return (await r.json()) as ChaptersResponse
}

/** The picture of the part right after step `seq` (a PNG the kernel renders). */
export function framePictureUrl(branch: string, seq: number, size: number): string {
  return `${API_HOST}/api/timeline/frame/${encodeURIComponent(branch)}/${seq}/picture?size=${size}`
}

const KIND_LABEL: Record<string, string> = {
  hole: 'Hole',
  cut: 'Cut',
  boss: 'Boss',
  subtract: 'Subtract',
  union: 'Union',
  intersect: 'Intersect',
  revolve: 'Revolve',
  extrude: 'Extrude',
  fillet: 'Fillet',
  chamfer: 'Chamfer',
  shell: 'Shell',
  loft: 'Loft',
  sweep: 'Sweep',
  box: 'Box',
  cylinder: 'Cylinder',
  sphere: 'Sphere',
  cone: 'Cone',
  torus: 'Torus',
  transform: 'Move',
  set_name: 'Name',
  'drawing.create_from_part': 'Drawing',
}

function readable(kind: string): string {
  const known = KIND_LABEL[kind]
  if (known) return known
  const words = kind.replace(/_/g, ' ').trim()
  return words.charAt(0).toUpperCase() + words.slice(1)
}

/** A chapter's title: its recorded name, else what it is ("Hole pattern ×4"). */
export function chapterTitle(c: Chapter): string {
  if (c.name) return c.name
  if (c.kind === 'pattern') {
    const first = c.instances[0]
    const of = first ? `${readable(first.kind)} pattern` : 'Pattern'
    return `${of} ×${c.instances.length}`
  }
  return readable(c.kind)
}

export type ChapterIconKey = keyof typeof ToolIcons

const ICON_OF: Record<string, ChapterIconKey> = {
  hole: 'hole',
  cut: 'subtract',
  boss: 'union',
  subtract: 'subtract',
  union: 'union',
  intersect: 'intersect',
  revolve: 'revolve',
  extrude: 'extrude',
  fillet: 'fillet',
  chamfer: 'chamfer',
  shell: 'shell',
  loft: 'loft',
  sweep: 'sweep',
  box: 'box',
  cylinder: 'cylinder',
  sphere: 'sphere',
  cone: 'cone',
  torus: 'torus',
  transform: 'translate',
}

/** The tool icon a chapter wears, or null when the kind has none (better no
 *  icon than a wrong one). A pattern wears the pattern icon. */
export function chapterIconKey(kind: string): ChapterIconKey | null {
  if (kind === 'pattern') return 'circularPattern'
  return ICON_OF[kind] ?? null
}

/** Whether a chapter is a step of the DOCUMENT rather than a feature of the
 *  part: a drawing made from the part changes nothing about it (its picture
 *  is the step before's). In SolidWorks or Inventor a drawing is its own
 *  document, never a row in the part's tree (Varun 2026-11-13: "why is
 *  there a drawing on the timeline?"). */
export function isDocumentChapter(c: Chapter): boolean {
  // Drawings and assemblies are documents MADE FROM the part: building
  // one changes nothing about it.
  return c.kind.startsWith('drawing') || c.kind.startsWith('assembly')
}

/** A size edit (`param.mould`, `param.name`) is recorded history, never a
 *  feature: editing the hole radius changes the hole, it adds no hole. */
function isEditStep(kind: string): boolean {
  return kind.startsWith('param.')
}

/** Whether a chapter is a row of the feature tree: not an edit or a
 *  delete (folded or not), nor the edits of a sketch that never became a
 *  feature. */
export function inFeatureTree(c: Chapter): boolean {
  return !isEdit(c) && !isEditStep(c.kind) && c.kind !== 'sketch'
}

/** Whether a chapter is a folded edit (see `foldEdits`). */
export function isEdit(c: Chapter): boolean {
  return c.kind === 'edit'
}

/**
 * Edits folded: consecutive size-edit steps become ONE `edit` chapter (a
 * pattern's edit writes one step per instance -- four holes, four steps --
 * for what the engineer did once). The slider and film strip keep it as a
 * moment of the history, because the part after it really differs (a frame
 * cut before the edit still shows the old size); the feature tree leaves it
 * out (`isEdit`), the edited feature showing its new size itself.
 */
export function foldEdits(cs: Chapter[]): Chapter[] {
  const out: Chapter[] = []
  for (const c of cs) {
    if (!isEditStep(c.kind)) {
      out.push(c)
      continue
    }
    // A delete and a size edit are different moments: grouped apart, and
    // named for what they did.
    const name = c.kind === 'param.suppress' ? 'Delete' : 'Edit'
    const prev = out[out.length - 1]
    if (prev && isEdit(prev) && prev.name === name) {
      out[out.length - 1] = {
        ...prev,
        events: [...prev.events, ...c.events],
        anchor: c.anchor,
        sound: prev.sound && c.sound,
        refusals: [...prev.refusals, ...c.refusals],
      }
    } else {
      out.push({ ...c, kind: 'edit', name })
    }
  }
  return out
}

/** The part's own history (tree, slider, film strip) and, apart, the
 *  document's steps (drawings) -- listed, not hidden. */
export function partChapters(cs: Chapter[]): { part: Chapter[]; documents: Chapter[] } {
  return {
    part: foldEdits(cs.filter((c) => !isDocumentChapter(c))),
    documents: cs.filter(isDocumentChapter),
  }
}

/** A part's name in the tree: the one it was given, else -- as established
 *  CAD trees name a body -- its first feature's ("Flange"), never an
 *  internal id ("solid_12"). */
/** A name that only says which tool made something ("Extrude 1", "Revolve",
 *  "Box"): a feature's name, not a part's. */
const TOOL_NAME = /^(extrude|revolve|sweep|loft|box|cylinder|sphere|cone|torus|part|solid)[_ ]?\d*$/i

/**
 * The part row's name. A name that says what the part is stands ("Flange",
 * "Bracket"); a part named only for the tool that made it ("Extrude 1", or
 * an internal "solid_7") reads "Part N", N its place in the tree -- so the
 * tree reads Part 1 > Extrude 1 > Sketch 2, not Extrude > Extrude (Varun
 * 2026-12-14). Without `ordinal`, an unnamed part reads as its first
 * feature, as before.
 */
export function partLabel(part: TreePart, features: Chapter[], ordinal?: number): string {
  const name = part.name.trim()
  const internal = name === '' || /^solid[_ ]?\d+$/i.test(name)
  // A chosen name stands ("Shaft", "Bracket").
  if (!internal && !TOOL_NAME.test(name)) return part.name
  const first = features[0]
  const firstTitle = first ? chapterTitle(first) : ''
  const capital = (t: string) => t.charAt(0).toUpperCase() + t.slice(1)
  // Its first feature says what it is ("Flange").
  if (firstTitle && !TOOL_NAME.test(firstTitle.trim())) return capital(firstTitle)
  // Named only for a tool: its place in the tree.
  if (ordinal !== undefined) return `Part ${ordinal}`
  if (!internal) return part.name
  if (firstTitle) return capital(firstTitle)
  return `Part ${part.solidId}`
}
