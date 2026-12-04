import {
  THUMB_EDGE_PX,
  encodeMimeFor,
  fitLongEdge,
  pagePlan,
  pdfImageLabel,
  pdfTooManyImages,
  sniffFileKind,
  type ImageMime,
  type PreparedAttachment,
  type PromptImage,
  type RenderRect,
} from '@/lib/prompt-attachments'

/**
 * ATTACHMENT PREPARATION (the browser half of `prompt-attachments.ts`)
 * ===================================================================
 * Turns a file the person attached into what the agent is sent: images at
 * most 1568 px on the long edge, and for a PDF every page as the whole page
 * plus four quarters, each quarter rendered fresh from the PDF so small
 * dimension text stays legible. Plus one small thumbnail for the chip and the
 * sent line.
 *
 * A file that cannot be given to the agent is REFUSED by name
 * (`AttachmentRefusal`): not an image or a PDF, a damaged image, a PDF that
 * does not parse, a password-protected PDF, a PDF with more pages than one
 * message carries. Never a silent drop, never a partial render passed off as
 * the document.
 *
 * pdf.js (`pdfjs-dist`) is loaded on the first PDF only, with its worker as a
 * Vite `?url` asset. Pages render on the main thread into canvases this
 * module owns (`disableWorkerRendering`), and the decoders and fonts pdf.js
 * fetches -- JPEG 2000 and JBIG2 (scanned drawings), CMaps, the standard
 * fonts -- come from the package's own files, bundled as assets
 * (`PDFJS_DATA`), so a scanned sheet renders its raster instead of a blank.
 */

export class AttachmentRefusal extends Error {
  readonly fileName: string
  constructor(fileName: string, message: string) {
    super(message)
    this.name = 'AttachmentRefusal'
    this.fileName = fileName
  }
}

export interface PrepareProgress {
  page: number
  pages: number
}

// ── Encoding helpers ─────────────────────────────────────────────────

function blobBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(reader.error ?? new Error('the file could not be read'))
    reader.onload = () => {
      const url = String(reader.result)
      const comma = url.indexOf(',')
      resolve(comma >= 0 ? url.slice(comma + 1) : '')
    }
    reader.readAsDataURL(blob)
  })
}

function canvasBlob(canvas: HTMLCanvasElement, mime: ImageMime): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob(
      (blob) => (blob ? resolve(blob) : reject(new Error(`the browser could not encode ${mime}`))),
      mime,
      mime === 'image/jpeg' ? 0.92 : undefined,
    )
  })
}

function makeCanvas(width: number, height: number): { canvas: HTMLCanvasElement; ctx: CanvasRenderingContext2D } {
  const canvas = document.createElement('canvas')
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext('2d')
  if (!ctx) throw new Error('the browser gave no 2D canvas')
  return { canvas, ctx }
}

/** Free a canvas's pixels now rather than at the next collection: a PDF
 *  renders five per page. */
function release(canvas: HTMLCanvasElement): void {
  canvas.width = 0
  canvas.height = 0
}

/** A ≤160 px JPEG data URL of `source`, on white (a transparent PNG would
 *  otherwise turn black in JPEG). */
function thumbnail(source: CanvasImageSource, width: number, height: number): string {
  const fit = fitLongEdge(width, height, THUMB_EDGE_PX)
  const { canvas, ctx } = makeCanvas(fit.width, fit.height)
  ctx.fillStyle = '#ffffff'
  ctx.fillRect(0, 0, fit.width, fit.height)
  ctx.imageSmoothingQuality = 'high'
  ctx.drawImage(source, 0, 0, fit.width, fit.height)
  const url = canvas.toDataURL('image/jpeg', 0.75)
  release(canvas)
  return url
}

// ── Images ───────────────────────────────────────────────────────────

async function prepareImage(name: string, bytes: Uint8Array<ArrayBuffer>, mime: ImageMime): Promise<PreparedAttachment> {
  let bitmap: ImageBitmap
  try {
    bitmap = await createImageBitmap(new Blob([bytes], { type: mime }))
  } catch {
    throw new AttachmentRefusal(name, `${name} could not be read as an image -- the file may be damaged.`)
  }
  try {
    const fit = fitLongEdge(bitmap.width, bitmap.height)
    const mimeType = encodeMimeFor(mime, fit.scaled)
    let data: string
    if (fit.scaled) {
      const { canvas, ctx } = makeCanvas(fit.width, fit.height)
      ctx.imageSmoothingQuality = 'high'
      ctx.drawImage(bitmap, 0, 0, fit.width, fit.height)
      data = await blobBase64(await canvasBlob(canvas, mimeType))
      release(canvas)
    } else {
      // Fits already: the bytes as they came, as what they are.
      data = await blobBase64(new Blob([bytes], { type: mime }))
    }
    const image: PromptImage = { label: name, mimeType, data }
    return { name, kind: 'image', images: [image], thumb: thumbnail(bitmap, bitmap.width, bitmap.height) }
  } finally {
    bitmap.close()
  }
}

// ── PDFs ─────────────────────────────────────────────────────────────

type Pdfjs = typeof import('pdfjs-dist')

let pdfjsPromise: Promise<Pdfjs> | null = null

/** pdf.js and its worker, loaded once, on the first PDF. A failed load is
 *  forgotten so the next PDF tries again. The LEGACY build: pdf.js 6's
 *  modern build calls `Promise.try` and `Map.prototype.getOrInsertComputed`,
 *  which only the newest browsers have; the legacy build carries them, so a
 *  customer site's older browser reads a drawing too. */
function loadPdfjs(): Promise<Pdfjs> {
  pdfjsPromise ??= Promise.all([
    import('pdfjs-dist/legacy/build/pdf.mjs'),
    import('pdfjs-dist/legacy/build/pdf.worker.min.mjs?url'),
  ])
    .then(([pdfjs, worker]) => {
      pdfjs.GlobalWorkerOptions.workerSrc = worker.default
      return pdfjs
    })
    .catch((err: unknown) => {
      pdfjsPromise = null
      throw err
    })
  return pdfjsPromise
}

/** The data files pdf.js asks for while it reads a PDF, as bundled asset
 *  URLs, fetched only when asked for. */
const PDFJS_DATA = import.meta.glob(
  [
    '/node_modules/pdfjs-dist/cmaps/*.bcmap',
    '/node_modules/pdfjs-dist/standard_fonts/*.{pfb,ttf}',
    '/node_modules/pdfjs-dist/wasm/*.wasm',
    '/node_modules/pdfjs-dist/wasm/*_nowasm_fallback.js',
  ],
  { query: '?url', import: 'default', exhaustive: true },
) as Record<string, () => Promise<string>>

const PDFJS_DATA_DIRS: Record<string, string> = {
  cMapUrl: 'cmaps',
  standardFontDataUrl: 'standard_fonts',
  wasmUrl: 'wasm',
}

/** pdf.js's `BinaryDataFactory` seam (used with `useWorkerFetch: false`):
 *  the worker asks the page for a file by kind and name, and gets the
 *  bundled copy. A file not bundled is an error pdf.js reports, never a
 *  guess. */
class BundledPdfData {
  async fetch({ kind, filename }: { kind: string; filename: string }): Promise<Uint8Array> {
    const dir = PDFJS_DATA_DIRS[kind]
    const load = dir ? PDFJS_DATA[`/node_modules/pdfjs-dist/${dir}/${filename}`] : undefined
    if (!load) throw new Error(`pdf.js asked for ${kind} "${filename}", which is not bundled`)
    const res = await fetch(await load())
    if (!res.ok) throw new Error(`pdf.js data "${filename}" did not load (HTTP ${res.status})`)
    return new Uint8Array(await res.arrayBuffer())
  }
}

type PdfPage = Awaited<ReturnType<Awaited<ReturnType<Pdfjs['getDocument']>['promise']>['getPage']>>

/** Render one rectangle of a page into a fresh canvas of exactly its pixel
 *  size, on white. */
async function renderRect(page: PdfPage, r: RenderRect): Promise<HTMLCanvasElement> {
  const viewport = page.getViewport({ scale: r.scale })
  const { canvas } = makeCanvas(r.width, r.height)
  await page.render({
    canvas,
    viewport,
    // Applied before the viewport transform, in device pixels: shifts the
    // crop's top-left corner to the canvas origin.
    transform: [1, 0, 0, 1, -r.x * r.scale, -r.y * r.scale],
    background: 'rgb(255,255,255)',
  }).promise
  return canvas
}

function errorName(err: unknown): string {
  return typeof err === 'object' && err !== null && 'name' in err ? String((err as { name: unknown }).name) : ''
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err)
}

async function preparePdf(
  name: string,
  bytes: Uint8Array<ArrayBuffer>,
  onProgress: (p: PrepareProgress) => void,
  isCancelled: () => boolean,
): Promise<PreparedAttachment> {
  let pdfjs: Pdfjs
  try {
    pdfjs = await loadPdfjs()
  } catch (err) {
    throw new AttachmentRefusal(name, `${name} could not be opened: the PDF reader did not load (${errorMessage(err)}).`)
  }
  const task = pdfjs.getDocument({
    // pdf.js takes ownership of the buffer it is given; it gets a copy.
    data: bytes.slice(),
    useWorkerFetch: false,
    BinaryDataFactory: BundledPdfData,
    disableWorkerRendering: true,
    // Data pdf.js cannot parse fails the page instead of rendering whatever
    // it could recover: a half-drawn sheet must not reach the agent as the
    // drawing.
    stopAtErrors: true,
  })
  let doc: Awaited<typeof task.promise>
  try {
    doc = await task.promise
  } catch (err) {
    await task.destroy().catch(() => undefined)
    if (errorName(err) === 'PasswordException') {
      throw new AttachmentRefusal(
        name,
        `${name} is password-protected. The agent cannot read an encrypted PDF -- save an unlocked copy and attach that.`,
      )
    }
    throw new AttachmentRefusal(name, `${name} could not be read as a PDF (${errorMessage(err)}).`)
  }
  try {
    const pages = doc.numPages
    const tooMany = pdfTooManyImages(name, pages)
    if (tooMany) throw new AttachmentRefusal(name, tooMany)
    const images: PromptImage[] = []
    let thumb: string | null = null
    for (let n = 1; n <= pages; n++) {
      if (isCancelled()) throw new AttachmentRefusal(name, `${name} was removed.`)
      onProgress({ page: n, pages })
      const page = await doc.getPage(n)
      try {
        const base = page.getViewport({ scale: 1 })
        let plan
        try {
          plan = pagePlan(base.width, base.height)
        } catch {
          throw new AttachmentRefusal(name, `${name}: page ${n} of ${pages} has no area to render.`)
        }
        for (const r of [plan.full, ...plan.tiles]) {
          let canvas: HTMLCanvasElement
          try {
            canvas = await renderRect(page, r)
          } catch (err) {
            throw new AttachmentRefusal(
              name,
              `${name}: page ${n} of ${pages} could not be rendered (${errorMessage(err)}).`,
            )
          }
          try {
            const data = await blobBase64(await canvasBlob(canvas, 'image/png'))
            images.push({ label: pdfImageLabel(name, n, pages, r.label), mimeType: 'image/png', data })
            if (thumb === null) thumb = thumbnail(canvas, canvas.width, canvas.height)
          } finally {
            release(canvas)
          }
        }
      } finally {
        page.cleanup()
      }
    }
    return { name, kind: 'pdf', pages, images, thumb }
  } finally {
    // The loading task owns the document and its worker.
    await task.destroy().catch(() => undefined)
  }
}

// ── Entry ────────────────────────────────────────────────────────────

/**
 * Prepare one attached file for the agent, under the name the person sees.
 * `onProgress` reports each PDF page as it starts rendering; `isCancelled`
 * stops a PDF between pages once its chip was removed. Throws
 * `AttachmentRefusal` -- naming the file -- for anything that cannot be sent.
 */
export async function prepareAttachment(
  file: Blob,
  name: string,
  onProgress: (p: PrepareProgress) => void = () => {},
  isCancelled: () => boolean = () => false,
): Promise<PreparedAttachment> {
  let bytes: Uint8Array<ArrayBuffer>
  try {
    bytes = new Uint8Array(await file.arrayBuffer())
  } catch (err) {
    throw new AttachmentRefusal(name, `${name} could not be read (${errorMessage(err)}).`)
  }
  const kind = sniffFileKind(bytes)
  if (kind === null) {
    throw new AttachmentRefusal(
      name,
      `${name} is not a PNG, JPEG, WebP or GIF image or a PDF -- the agent can be given only those.`,
    )
  }
  if (kind === 'application/pdf') return preparePdf(name, bytes, onProgress, isCancelled)
  return prepareImage(name, bytes, kind)
}
