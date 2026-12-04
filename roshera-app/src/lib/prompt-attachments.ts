/**
 * IMAGES AND DRAWINGS TRAVEL WITH THE MESSAGE (Varun, 2026-12-04)
 * ================================================================
 * "Where user can attach an image that an agent can read." An engineer drops
 * the drawing or the photo they want built onto the Blackboard's composer, and
 * the agent receives it as images it can read, beside the words.
 *
 * This module is the pure half: what is sent, what is refused, what the
 * notebook keeps. Reading files, decoding pictures and rendering PDF pages
 * happen in the browser (`attachment-prepare.ts`); nothing here touches the
 * DOM, so all of it is proven under node.
 *
 * # What the agent receives
 * One `session/prompt` content array:
 *
 *     text      the person's words (and the selection block, if any)
 *     text      "Attachment 1 of 2: drawing.pdf -- a PDF drawing, 2 pages ..."
 *     text      "drawing.pdf, page 1 of 2, whole page"
 *     image     the page, long edge 1568 px
 *     text      "drawing.pdf, page 1 of 2, top-left quarter"
 *     image     that quarter, rendered fresh from the PDF at long edge 1568 px
 *     ...       the other three quarters, then page 2, then the next file
 *
 * No words: no empty text block (the model API refuses one); the first
 * attachment's own text block leads instead.
 *
 * # Why the quarters
 * A whole drawing sheet at 1568 px leaves 2.5 mm dimension text a few pixels
 * tall. Each quarter is rendered again from the vector PDF at the scale that
 * makes ITS long edge 1568 px, so small text stays legible -- the same cut as
 * `roshera-eval/nist-bench/render_pages.py` (a 2 x 2 grid, 8 % overlap, so a
 * dimension on a centre line is whole in at least one quarter). 1568 px is
 * where the model downsizes anyway; bigger only costs bytes.
 *
 * # Limits, refused before anything is sent
 * - 100 images per message (the model API's limit);
 * - 5 MB of base64 per image (the model API's limit);
 * - the whole content array within what the agent connection takes in ONE
 *   POST: `/acp` refuses a body over 16 MiB (`acp_gate.rs`
 *   `MAX_ACP_POST_BYTES`, mirroring `agent-client-protocol-http`'s own
 *   `MAX_POST_BODY_BYTES`) with an HTTP 413, so a message over it can never
 *   arrive. A small reserve is kept for the JSON-RPC envelope around the
 *   array. (The model API's own 32 MB request limit is wider; the
 *   transport's is the one that binds.)
 * Each refusal names the attachment that crossed the line and by how much,
 * so the person knows exactly what to remove.
 *
 * # What the notebook keeps
 * Never an image. The sent line's text carries the words and, after any
 * selection block, one fenced `roshera:attachments` block: one JSON line per
 * file with its name, kind, page count and how many images the agent was
 * given. The notebook's text is POSTed to the backend (a 2 MB body limit) and
 * read back by the agent through its blackboard tools, so a picture in it
 * would cost both. Small thumbnails live beside it, in this browser only
 * (`attachment-thumbs.ts`). Like the selection fence, the attachments fence is
 * deliberately NOT a card kind: it carries no verdict.
 */

// ── Sizes ────────────────────────────────────────────────────────────

/** The long edge every image is sent at, at most. */
export const LONG_EDGE_PX = 1568
/** The long edge of the thumbnail a sent line shows. */
export const THUMB_EDGE_PX = 160
/** A PDF page is cut into GRID x GRID quarters... */
export const TILE_GRID = 2
/** ...each reaching this fraction of a cell past its edges. */
export const TILE_OVERLAP = 0.08
/** The whole page, then its quarters. */
export const IMAGES_PER_PDF_PAGE = 1 + TILE_GRID * TILE_GRID

// ── Limits ───────────────────────────────────────────────────────────

/** The model API's limit on images in one request. */
export const MAX_IMAGES_PER_MESSAGE = 100
/** The model API's limit on one image, as base64. */
export const MAX_IMAGE_BASE64_BYTES = 5 * 1024 * 1024
/** The largest POST body the `/acp` agent surface accepts. */
export const ACP_POST_LIMIT_BYTES = 16 * 1024 * 1024
/** Kept free for the JSON-RPC envelope around the content array
 *  (`{"jsonrpc":"2.0","id":..,"method":"session/prompt","params":{"sessionId":..,"prompt":` ... `}}`). */
export const PROMPT_ENVELOPE_RESERVE_BYTES = 4096
/** The largest content array one message may carry, serialized. */
export const MAX_PROMPT_BYTES = ACP_POST_LIMIT_BYTES - PROMPT_ENVELOPE_RESERVE_BYTES

/** What the file picker offers. The bytes decide, not this. */
export const ACCEPTED_FILES = 'image/png,image/jpeg,image/webp,image/gif,application/pdf,.png,.jpg,.jpeg,.webp,.gif,.pdf'

// ── File kinds ───────────────────────────────────────────────────────

export type ImageMime = 'image/png' | 'image/jpeg' | 'image/gif' | 'image/webp'
export type FileKind = ImageMime | 'application/pdf'

function startsWith(bytes: Uint8Array, at: number, ascii: string): boolean {
  if (bytes.length < at + ascii.length) return false
  for (let i = 0; i < ascii.length; i++) if (bytes[at + i] !== ascii.charCodeAt(i)) return false
  return true
}

/** What a file is, from its first bytes. The model API rejects an image whose
 *  declared type differs from its bytes, and a file's name or the browser's
 *  guess can be wrong; the signature cannot. `null`: not a file the agent
 *  can be given. */
export function sniffFileKind(bytes: Uint8Array): FileKind | null {
  if (bytes.length >= 8 && bytes[0] === 0x89 && startsWith(bytes, 1, 'PNG\r\n\x1a\n')) return 'image/png'
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return 'image/jpeg'
  if (startsWith(bytes, 0, 'GIF87a') || startsWith(bytes, 0, 'GIF89a')) return 'image/gif'
  if (startsWith(bytes, 0, 'RIFF') && startsWith(bytes, 8, 'WEBP')) return 'image/webp'
  if (startsWith(bytes, 0, '%PDF-')) return 'application/pdf'
  return null
}

// ── Image size ───────────────────────────────────────────────────────

export interface FittedSize {
  width: number
  height: number
  /** Whether the image had to shrink to fit. */
  scaled: boolean
}

/** The size an image is sent at: its long edge at most `longEdge`, its aspect
 *  kept, never under one pixel; an image that already fits is untouched. */
export function fitLongEdge(width: number, height: number, longEdge: number = LONG_EDGE_PX): FittedSize {
  const long = Math.max(width, height)
  if (long <= longEdge) return { width, height, scaled: false }
  const k = longEdge / long
  return {
    width: Math.max(1, Math.min(longEdge, Math.round(width * k))),
    height: Math.max(1, Math.min(longEdge, Math.round(height * k))),
    scaled: true,
  }
}

/** The type a shrunk image is re-encoded as: JPEG only if it was JPEG (a
 *  photo); PNG for everything else (line art and screenshots keep their
 *  edges). An image sent as it came keeps its own type. */
export function encodeMimeFor(source: ImageMime, scaled: boolean): ImageMime {
  if (!scaled) return source
  return source === 'image/jpeg' ? 'image/jpeg' : 'image/png'
}

// ── A PDF page, cut for the agent ────────────────────────────────────

/** One image to render from a page: a rectangle of the page (in the page's
 *  own units at scale 1, rotation applied, origin top-left), the scale it is
 *  rendered at, and the pixel size that gives. */
export interface RenderRect {
  label: string
  x: number
  y: number
  w: number
  h: number
  scale: number
  width: number
  height: number
}

export interface PagePlan {
  full: RenderRect
  tiles: RenderRect[]
}

const ROW_NAMES = ['top', 'bottom']
const COL_NAMES = ['left', 'right']
const WHOLE_PAGE = 'whole page'

function quarterName(row: number, col: number): string {
  return `${ROW_NAMES[row]}-${COL_NAMES[col]} quarter`
}

/** The parts of one page, in the order they are sent: the whole page, then
 *  its quarters in reading order. The names `pagePlan` gives its rectangles,
 *  so a sent line's record can name every image again without the images. */
export function pageParts(): string[] {
  const parts = [WHOLE_PAGE]
  for (let row = 0; row < TILE_GRID; row++) for (let col = 0; col < TILE_GRID; col++) parts.push(quarterName(row, col))
  return parts
}

function rect(label: string, x: number, y: number, w: number, h: number, longEdge: number): RenderRect {
  const scale = longEdge / Math.max(w, h)
  return {
    label,
    x,
    y,
    w,
    h,
    scale,
    width: Math.max(1, Math.min(longEdge, Math.round(w * scale))),
    height: Math.max(1, Math.min(longEdge, Math.round(h * scale))),
  }
}

/**
 * How a page of `width` x `height` (PDF points, as the page is viewed) is
 * sent: the whole page, then its quarters in reading order (top-left,
 * top-right, bottom-left, bottom-right), each quarter reaching `TILE_OVERLAP`
 * of a cell past the centre lines and clamped at the page's edges -- the cut
 * `render_pages.py` makes -- and each rendered at the scale that makes its
 * own long edge `longEdge` pixels.
 */
export function pagePlan(width: number, height: number, longEdge: number = LONG_EDGE_PX): PagePlan {
  if (!(Number.isFinite(width) && Number.isFinite(height) && width > 0 && height > 0)) {
    throw new RangeError(`a page of ${width} x ${height} has no area to render`)
  }
  const cellW = width / TILE_GRID
  const cellH = height / TILE_GRID
  const padW = cellW * TILE_OVERLAP
  const padH = cellH * TILE_OVERLAP
  const tiles: RenderRect[] = []
  for (let row = 0; row < TILE_GRID; row++) {
    for (let col = 0; col < TILE_GRID; col++) {
      const left = Math.max(0, col * cellW - padW)
      const top = Math.max(0, row * cellH - padH)
      const right = Math.min(width, (col + 1) * cellW + padW)
      const bottom = Math.min(height, (row + 1) * cellH + padH)
      tiles.push(rect(quarterName(row, col), left, top, right - left, bottom - top, longEdge))
    }
  }
  return { full: rect(WHOLE_PAGE, 0, 0, width, height, longEdge), tiles }
}

/** The name an attachment goes by in this message: its file name, or
 *  `fallback` when it has none (a pasted screenshot), made unique against
 *  the names already attached ("image.png", "image (2).png") so every label
 *  the agent reads points at one file. */
export function attachmentName(fileName: string, taken: ReadonlySet<string>, fallback: string = 'pasted image.png'): string {
  const base = fileName.trim() === '' ? fallback : fileName.trim()
  if (!taken.has(base)) return base
  const dot = base.lastIndexOf('.')
  const stem = dot > 0 ? base.slice(0, dot) : base
  const ext = dot > 0 ? base.slice(dot) : ''
  for (let n = 2; ; n++) {
    const candidate = `${stem} (${n})${ext}`
    if (!taken.has(candidate)) return candidate
  }
}

/** The label the agent reads before one image of a PDF page. */
export function pdfImageLabel(name: string, page: number, pages: number, part: string): string {
  return `${name}, page ${page} of ${pages}, ${part}`
}

// ── A prepared attachment ────────────────────────────────────────────

export interface PromptImage {
  /** What the agent reads just before this image. */
  label: string
  mimeType: ImageMime
  /** Base64, no data-URL prefix. */
  data: string
}

export interface PreparedAttachment {
  name: string
  kind: 'image' | 'pdf'
  /** A PDF's page count. */
  pages?: number
  images: PromptImage[]
  /** A data URL of at most `THUMB_EDGE_PX`, or null when none was made. */
  thumb: string | null
}

export type PromptTextBlock = { type: 'text'; text: string }
export type PromptImageBlock = { type: 'image'; data: string; mimeType: ImageMime }
export type PromptBlock = PromptTextBlock | PromptImageBlock

function plural(n: number, one: string, many: string = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`
}

/** What an attachment's opening text block is written from: its name, its
 *  kind and a PDF's page count -- all three kept by the sent line's record. */
export type AttachmentHead = Pick<PreparedAttachment, 'name' | 'kind' | 'pages'>

/** The text block that opens one attachment. */
export function attachmentIntro(att: AttachmentHead, index: number, total: number): string {
  const head = `Attachment ${index + 1} of ${total}: ${att.name}`
  const what =
    att.kind === 'pdf'
      ? `a PDF, ${plural(att.pages ?? 0, 'page')}. Each page follows as the whole page, then its ` +
        `top-left, top-right, bottom-left and bottom-right quarters (overlapping a little), ` +
        `rendered larger so small dimension text is legible.`
      : `an image.`
  return (
    `${head} -- ${what} Each image is labelled just before it. ` +
    `If you cannot see the images, say so plainly; do not guess at what they show.`
  )
}

/** The blocks one attachment adds to the message, attachment `index` of
 *  `total`: its opening text block, then each image after its own label. */
export function attachmentBlocks(att: PreparedAttachment, index: number, total: number): PromptBlock[] {
  const blocks: PromptBlock[] = [{ type: 'text', text: attachmentIntro(att, index, total) }]
  for (const image of att.images) {
    blocks.push({ type: 'text', text: image.label })
    blocks.push({ type: 'image', data: image.data, mimeType: image.mimeType })
  }
  return blocks
}

/** The content array for one message: the words first (when there are any),
 *  then each attachment in order -- its opening text block, then each image
 *  after its own label. */
export function buildPrompt(text: string, atts: readonly PreparedAttachment[]): PromptBlock[] {
  const blocks: PromptBlock[] = []
  if (text.trim() !== '') blocks.push({ type: 'text', text })
  atts.forEach((att, i) => blocks.push(...attachmentBlocks(att, i, atts.length)))
  return blocks
}

// ── What one attachment gave the agent, for the person to see ────────

/** One image as the agent got it: the label block just before it, verbatim,
 *  and the image block's own type and base64. */
export interface SentImage {
  label: string
  mimeType: ImageMime
  data: string
}

/** One attachment as the agent got it (or will get it, from the composer):
 *  its opening text block verbatim, then its images in send order. */
export interface SentAttachment {
  name: string
  kind: 'image' | 'pdf'
  pages?: number
  intro: string
  images: SentImage[]
}

/**
 * Attachment `index` of `total`, read back from the very blocks
 * `buildPrompt` sends for it (`attachmentBlocks`): the opening text block,
 * then each image with the text block before it as its label. Never a second
 * walk over the prepared images, so what the viewer lists cannot drift from
 * what was sent.
 */
export function sentAttachmentOf(att: PreparedAttachment, index: number, total: number): SentAttachment {
  const [intro, ...rest] = attachmentBlocks(att, index, total)
  const images: SentImage[] = []
  let label = ''
  for (const b of rest) {
    if (b.type === 'text') label = b.text
    else images.push({ label, mimeType: b.mimeType, data: b.data })
  }
  const head = att.kind === 'pdf' && att.pages !== undefined ? { pages: att.pages } : {}
  return { name: att.name, kind: att.kind, ...head, intro: intro.type === 'text' ? intro.text : '', images }
}

/** Every attachment of one message, as the agent got them, in order. */
export function sentAttachments(atts: readonly PreparedAttachment[]): SentAttachment[] {
  return atts.map((att, i) => sentAttachmentOf(att, i, atts.length))
}

const SENT_MIMES: readonly string[] = ['image/png', 'image/jpeg', 'image/gif', 'image/webp']
const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/

/** A stored `SentAttachment` read back from this browser's storage: the
 *  exact shape, image types the agent can be sent, base64 data -- else null,
 *  so nothing malformed ever becomes an `<img>` source. */
export function parseSentAttachment(raw: unknown): SentAttachment | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null
  const o = raw as Record<string, unknown>
  if (typeof o.name !== 'string' || typeof o.intro !== 'string' || !Array.isArray(o.images)) return null
  if (o.kind !== 'image' && o.kind !== 'pdf') return null
  if (o.pages !== undefined && !(o.kind === 'pdf' && Number.isInteger(o.pages) && (o.pages as number) >= 1)) return null
  const images: SentImage[] = []
  for (const img of o.images as unknown[]) {
    if (typeof img !== 'object' || img === null) return null
    const i = img as Record<string, unknown>
    if (typeof i.label !== 'string' || typeof i.data !== 'string' || typeof i.mimeType !== 'string') return null
    if (!SENT_MIMES.includes(i.mimeType) || !BASE64_RE.test(i.data)) return null
    images.push({ label: i.label, mimeType: i.mimeType as ImageMime, data: i.data })
  }
  const head = o.pages !== undefined ? { pages: o.pages as number } : {}
  return { name: o.name, kind: o.kind, ...head, intro: o.intro, images }
}

/** The image as the browser shows it: the base64 that was sent, unchanged. */
export function sentImageUrl(image: SentImage): string {
  return `data:${image.mimeType};base64,${image.data}`
}

/** The bytes base64 `data` decodes to: the image file the agent received. */
export function base64DecodedBytes(data: string): number {
  const pad = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0
  return Math.floor((data.length * 3) / 4) - pad
}

// ── Sizes on the wire ────────────────────────────────────────────────

const encoder = new TextEncoder()

function utf8Bytes(s: string): number {
  return encoder.encode(s).length
}

function textBlockBytes(text: string): number {
  return utf8Bytes(JSON.stringify({ type: 'text', text }))
}

/** `{"type":"image","data":"<b64>","mimeType":"…"}` -- base64 is ASCII and
 *  never escaped, so the block's size is its frame plus the data's length;
 *  no 16 MB string is built to measure it. */
function imageBlockBytes(image: PromptImage): number {
  return utf8Bytes(JSON.stringify({ type: 'image', data: '', mimeType: image.mimeType })) + image.data.length
}

/** The serialized size of each attachment's blocks, in order. */
function attachmentByteSizes(atts: readonly PreparedAttachment[]): number[] {
  return atts.map((att, i) => {
    let n = textBlockBytes(attachmentIntro(att, i, atts.length))
    for (const image of att.images) n += 1 + textBlockBytes(image.label) + 1 + imageBlockBytes(image)
    return n
  })
}

/** The exact UTF-8 size of `JSON.stringify(buildPrompt(text, atts))`. */
export function promptBytes(text: string, atts: readonly PreparedAttachment[]): number {
  const parts: number[] = []
  if (text.trim() !== '') parts.push(textBlockBytes(text))
  parts.push(...attachmentByteSizes(atts))
  // `[` + parts joined by `,` + `]`.
  return 2 + parts.reduce((a, b) => a + b, 0) + Math.max(0, parts.length - 1)
}

// ── Limits ───────────────────────────────────────────────────────────

/** A byte count as words: "1 byte", "700 bytes", "2 KB", "16.0 MB". */
export function formatBytes(n: number): string {
  if (n < 1024) return plural(n, 'byte')
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`
  return `${(n / (1024 * 1024)).toFixed(1)} MB`
}

export interface LimitRefusal {
  /** The attachment that crossed the limit. */
  attachment: string
  /** What to tell the person. */
  message: string
}

/** A PDF of `pages` pages is more images than one message carries, on its
 *  own: say so before a page is rendered. `null` when it fits. */
export function pdfTooManyImages(name: string, pages: number): string | null {
  const n = pages * IMAGES_PER_PDF_PAGE
  if (n <= MAX_IMAGES_PER_MESSAGE) return null
  return (
    `${name} has ${plural(pages, 'page')}, which is ${n} images (each page goes whole and as four ` +
    `quarters); one message carries at most ${MAX_IMAGES_PER_MESSAGE} -- ${n - MAX_IMAGES_PER_MESSAGE} over. ` +
    `Split the PDF and send at most ${Math.floor(MAX_IMAGES_PER_MESSAGE / IMAGES_PER_PDF_PAGE)} pages per message.`
  )
}

/**
 * Whether one message with these words and attachments can be sent, checked
 * in attachment order so the refusal names the attachment that crossed the
 * line: an image over the model's per-image limit, the image count past
 * `MAX_IMAGES_PER_MESSAGE`, or the serialized content past
 * `MAX_PROMPT_BYTES`. `null`: send it.
 */
export function checkPromptLimits(text: string, atts: readonly PreparedAttachment[]): LimitRefusal | null {
  if (atts.length === 0) return null
  const sizes = attachmentByteSizes(atts)
  // `[` `]`, the words and their comma.
  let bytes = 2 + (text.trim() !== '' ? textBlockBytes(text) : 0)
  let images = 0
  for (let i = 0; i < atts.length; i++) {
    const att = atts[i]
    for (const image of att.images) {
      if (image.data.length > MAX_IMAGE_BASE64_BYTES) {
        const where = image.label === att.name ? att.name : image.label
        return {
          attachment: att.name,
          message:
            `${where} is ${formatBytes(image.data.length)} once encoded; the model takes at most ` +
            `${formatBytes(MAX_IMAGE_BASE64_BYTES)} per image -- ${formatBytes(image.data.length - MAX_IMAGE_BASE64_BYTES)} over. ` +
            `Remove it, or attach a smaller copy.`,
        }
      }
    }
    images += att.images.length
    if (images > MAX_IMAGES_PER_MESSAGE) {
      const over = images - MAX_IMAGES_PER_MESSAGE
      const alone = att.images.length > MAX_IMAGES_PER_MESSAGE
      return {
        attachment: att.name,
        message: alone
          ? `${att.name} is ${att.images.length} images on its own; one message carries at most ` +
            `${MAX_IMAGES_PER_MESSAGE} -- ${over} over.`
          : `${att.name} brings this message to ${images} images; one message carries at most ` +
            `${MAX_IMAGES_PER_MESSAGE} -- ${over} over. Remove it, or send it in a message of its own.`,
      }
    }
    bytes += sizes[i] + (bytes > 2 ? 1 : 0)
    if (bytes > MAX_PROMPT_BYTES) {
      return {
        attachment: att.name,
        message:
          `${att.name} brings this message to ${formatBytes(bytes)}; the agent connection takes at most ` +
          `${formatBytes(MAX_PROMPT_BYTES)} per message -- ${formatBytes(bytes - MAX_PROMPT_BYTES)} over. ` +
          `Remove it, or send it in a message of its own.`,
      }
    }
  }
  return null
}

// ── What the notebook keeps ──────────────────────────────────────────

export const ATTACHMENTS_FENCE = 'roshera:attachments'

/** One attachment as the sent line records it. */
export interface AttachmentRecord {
  name: string
  kind: 'image' | 'pdf'
  pages?: number
  /** How many images the agent was given for it. */
  images: number
}

export function recordOf(att: PreparedAttachment): AttachmentRecord {
  return att.kind === 'pdf' && att.pages !== undefined
    ? { name: att.name, kind: att.kind, pages: att.pages, images: att.images.length }
    : { name: att.name, kind: att.kind, images: att.images.length }
}

/** JSON with every backtick escaped, so no file name can close the fence. */
function fenceLine(obj: AttachmentRecord): string {
  return JSON.stringify(obj).replace(/`/g, '\\u0060')
}

/** The sent line's text: the words as sent, then the record block. Nothing
 *  attached: the words, byte for byte. */
export function withAttachmentRecord(text: string, records: readonly AttachmentRecord[]): string {
  if (records.length === 0) return text
  const block = ['```' + ATTACHMENTS_FENCE, ...records.map(fenceLine), '```'].join('\n')
  return text.trim() === '' ? block : `${text}\n\n${block}`
}

const TRAILING_RECORD = new RegExp('(?:^|\\n+)```' + ATTACHMENTS_FENCE + '\\n([\\s\\S]*?)\\n```\\s*$')

function parseRecord(raw: unknown): AttachmentRecord | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null
  const o = raw as Record<string, unknown>
  for (const k of Object.keys(o)) if (!['name', 'kind', 'pages', 'images'].includes(k)) return null
  if (typeof o.name !== 'string' || o.name === '') return null
  if (o.kind !== 'image' && o.kind !== 'pdf') return null
  if (!Number.isInteger(o.images) || (o.images as number) < 0) return null
  if (o.pages === undefined) return { name: o.name, kind: o.kind, images: o.images as number }
  if (o.kind !== 'pdf' || !Number.isInteger(o.pages) || (o.pages as number) < 1) return null
  return { name: o.name, kind: o.kind, pages: o.pages as number, images: o.images as number }
}

/**
 * A stored line read back: the text before the record block, and the
 * records when a trailing, well-formed block ends it. Anything else -- no
 * block, a block mid-text, a line that does not parse -- is the text as
 * written, with no records: never a guessed chip.
 */
export function splitAttachments(text: string): { prose: string; records: AttachmentRecord[] | null } {
  const m = TRAILING_RECORD.exec(text)
  if (!m) return { prose: text, records: null }
  const records: AttachmentRecord[] = []
  for (const row of m[1].split('\n')) {
    let raw: unknown
    try {
      raw = JSON.parse(row)
    } catch {
      return { prose: text, records: null }
    }
    const r = parseRecord(raw)
    if (r === null) return { prose: text, records: null }
    records.push(r)
  }
  if (records.length === 0) return { prose: text, records: null }
  return { prose: text.slice(0, m.index), records }
}

/** What a record's chip says after the name: "PDF · 5 pages", "image". */
export function recordDetail(r: AttachmentRecord): string {
  return r.kind === 'pdf' ? `PDF · ${plural(r.pages ?? 0, 'page')}` : 'image'
}

/**
 * The labels the agent read before each of a record's images, named again
 * from the record alone: an image is its name; a PDF is every page as the
 * whole page and its quarters (`pageParts`, the names `pagePlan` gives).
 * `null` when the record's image count is not what that plan makes -- then
 * the count is all that is known, and no list is guessed.
 */
export function recordImageLabels(r: AttachmentRecord): string[] | null {
  if (r.kind === 'image') return r.images === 1 ? [r.name] : null
  if (r.pages === undefined || r.images !== r.pages * IMAGES_PER_PDF_PAGE) return null
  const labels: string[] = []
  for (let page = 1; page <= r.pages; page++) {
    for (const part of pageParts()) labels.push(pdfImageLabel(r.name, page, r.pages, part))
  }
  return labels
}

/** What the viewer says of an attachment whose full images this browser no
 *  longer holds: that plainly, the count, and the labels from the record. */
export interface GoneView {
  message: string
  images: number
  labels: string[] | null
}

export function goneView(r: AttachmentRecord): GoneView {
  const labels = recordImageLabels(r)
  return {
    message:
      `The full images of this message are no longer stored in this browser. ` +
      `The agent was sent ${plural(r.images, 'image')} for ${r.name}${labels ? ':' : '.'}`,
    images: r.images,
    labels,
  }
}

// ── A turn the model could not take ──────────────────────────────────

const IMAGE_WORDS_RE = /\b(images?|vision|multi-?modal|image_url|media[_ ]type|mime[_ ]?type)\b/i
/** An image error about HOW MANY or HOW BIG, not about images at all. */
const IMAGE_LIMIT_WORDS_RE = /too many|too large|too big|exceed|maximum|\bmax\b|\blimit|\bsize\b/i

/**
 * How a failed turn that carried attachments reads, when the failure was
 * about them; `null` otherwise (the ordinary failure text applies).
 *
 * - HTTP 413: the agent surface refused the body as too large. The composer
 *   checks the limit first, so this is the server's limit having changed
 *   under the app -- said as a size refusal, never "Agent turn failed".
 * - An error about images that names a count or a size: a limit, not a
 *   model that cannot see. The agent's conversation re-sends earlier turns'
 *   images, so a message that passed the composer's own check can still
 *   cross the model's limit counted over the whole conversation.
 * - Any other error whose words are about images (a provider or model that
 *   does not take image input): said as that.
 * Both come before any "provider unreachable" framing could claim a network
 * fault, with the provider's words verbatim.
 */
export function attachmentTurnFailure(input: {
  status?: number
  detail: string
  hadImages: boolean
  provider: string | null
}): string | null {
  if (!input.hadImages) return null
  if (input.status === 413) {
    return (
      `Message too large for the agent connection: the backend refused it (HTTP 413), over ` +
      `${formatBytes(ACP_POST_LIMIT_BYTES)} in one message. Send fewer or smaller attachments.`
    )
  }
  if (!IMAGE_WORDS_RE.test(input.detail)) return null
  const who = input.provider ? `the "${input.provider}" provider's model` : 'the model behind the agent'
  if (IMAGE_LIMIT_WORDS_RE.test(input.detail)) {
    return (
      `The attached images were refused as over a limit: ${who} takes only so many images, ` +
      `and so many bytes, in one request.\n\n` +
      `Its words, verbatim: ${input.detail}\n\n` +
      `Images sent earlier in this conversation are sent again with every message and count ` +
      `too. Send fewer or smaller attachments, or start a new conversation.`
    )
  }
  return (
    `The agent could not take the attached images: ${who} refused them.\n\n` +
    `Its words, verbatim: ${input.detail}\n\n` +
    `Choose a model that reads images in AI setup, or resend the message without the attachments.`
  )
}
