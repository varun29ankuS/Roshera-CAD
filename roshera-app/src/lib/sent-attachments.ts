import {
  goneView,
  parseSentAttachment,
  type AttachmentRecord,
  type GoneView,
  type SentAttachment,
} from './prompt-attachments.ts'

/**
 * WHAT A SENT MESSAGE GAVE THE AGENT, KEPT SO THE PERSON CAN SEE IT
 * ==================================================================
 * "I cannot click the input file.png and see what was sent" (Varun,
 * 2026-12-04). A sent line's chip opens a viewer of exactly the image blocks
 * the agent got (`prompt-attachments.ts` `sentAttachments`, read back from
 * the blocks `buildPrompt` sends). The notebook keeps none of those images
 * (its text goes to the backend and back to the agent), so they are kept
 * here, in this browser only:
 *
 * - in memory for the session, written the moment the line is;
 * - in IndexedDB, keyed by the notebook line id and the attachment's index,
 *   so the viewer still works after a reload.
 *
 * Both are bounded -- `MAX_SENT_MESSAGES` messages and `MAX_SENT_BYTES` in
 * all, whichever binds first -- and the oldest message goes first. Sizes are
 * counted as the characters stored (the base64 of every image, its label and
 * the opening text); base64 is ASCII, so that is its byte count.
 *
 * Every IndexedDB access is caught: a private window or blocked storage
 * throws, and then the session's memory is all there is. When an attachment's
 * images are not found anywhere (evicted, another browser, storage blocked,
 * a line sent before this existed) the lookup says so -- `gone`, with the
 * labels named again from the line's record -- never a blank image.
 *
 * The storage backend is injectable so the logic is proven under node; the
 * app's default store opens IndexedDB on first use.
 */

export const MAX_SENT_MESSAGES = 20
export const MAX_SENT_BYTES = 150 * 1024 * 1024

export interface SentCaps {
  messages: number
  bytes: number
}

const DEFAULT_CAPS: SentCaps = { messages: MAX_SENT_MESSAGES, bytes: MAX_SENT_BYTES }

/** One stored message, without its images: small enough to list them all. */
export interface SentMessageMeta {
  lineId: string
  /** Larger is newer. */
  seq: number
  bytes: number
  /** How many attachments it carried (indexes 0..count-1). */
  count: number
}

/** Where the images persist beyond the session (IndexedDB in the app). */
export interface SentStoreBackend {
  /** Every stored message's meta. */
  listMessages(): Promise<SentMessageMeta[]>
  /** One attachment, as stored; `undefined` when there is none. */
  getAttachment(lineId: string, index: number): Promise<unknown>
  /** Store one message's attachments and its meta, removing `evict`, in one
   *  transaction. */
  putMessage(meta: SentMessageMeta, atts: readonly SentAttachment[], evict: readonly SentMessageMeta[]): Promise<void>
}

export type SentLookup =
  | { state: 'stored'; attachment: SentAttachment }
  | { state: 'gone'; gone: GoneView }

/** The characters one message's attachments occupy when stored. */
export function sentBytes(atts: readonly SentAttachment[]): number {
  let n = 0
  for (const a of atts) {
    n += a.name.length + a.intro.length
    for (const img of a.images) n += img.label.length + img.mimeType.length + img.data.length
  }
  return n
}

/**
 * Which stored messages to drop so `incoming` fits: oldest first, until at
 * most `caps.messages` messages and `caps.bytes` in all remain, `incoming`
 * included. `keep: false` when `incoming` alone is over the byte cap (then
 * nothing is dropped for it). A message already stored under the same line
 * id is replaced, so it is dropped too.
 */
export function planEviction(
  existing: readonly SentMessageMeta[],
  incoming: SentMessageMeta,
  caps: SentCaps = DEFAULT_CAPS,
): { keep: boolean; evict: SentMessageMeta[] } {
  if (incoming.bytes > caps.bytes) return { keep: false, evict: [] }
  const same = existing.filter((m) => m.lineId === incoming.lineId)
  const others = existing.filter((m) => m.lineId !== incoming.lineId).sort((a, b) => a.seq - b.seq)
  const evict = [...same]
  let count = others.length + 1
  let bytes = others.reduce((s, m) => s + m.bytes, 0) + incoming.bytes
  for (const m of others) {
    if (count <= caps.messages && bytes <= caps.bytes) break
    evict.push(m)
    count -= 1
    bytes -= m.bytes
  }
  return { keep: true, evict }
}

export interface SentAttachmentStore {
  /** Keep what one sent line gave the agent: in memory now, then persisted.
   *  The promise settles when the persisting is done or has failed; it never
   *  rejects. */
  remember(lineId: string, atts: readonly SentAttachment[]): Promise<void>
  /** Attachment `index` of a sent line, or why it cannot be shown. Never
   *  rejects. */
  lookup(lineId: string, index: number, record: AttachmentRecord): Promise<SentLookup>
  /** Forget the session's copy (a reload, in tests). Storage is untouched. */
  forgetMemory(): void
}

interface MemoryEntry {
  meta: SentMessageMeta
  atts: readonly SentAttachment[]
}

export function createSentAttachmentStore(options: {
  backend: () => Promise<SentStoreBackend | null>
  caps?: SentCaps
}): SentAttachmentStore {
  const caps = options.caps ?? DEFAULT_CAPS
  // Insertion order is age: the oldest entry first.
  const memory = new Map<string, MemoryEntry>()
  let lastSeq = 0

  function nextSeq(): number {
    lastSeq = Math.max(Date.now(), lastSeq + 1)
    return lastSeq
  }

  // Writes run one after another, so each eviction plan sees the one
  // before it: two quick sends never leave the store over its caps.
  let writes: Promise<void> = Promise.resolve()

  function persist(meta: SentMessageMeta, atts: readonly SentAttachment[]): Promise<void> {
    writes = writes.then(() => write(meta, atts))
    return writes
  }

  async function write(meta: SentMessageMeta, atts: readonly SentAttachment[]): Promise<void> {
    try {
      const backend = await options.backend()
      if (!backend) return
      const plan = planEviction(await backend.listMessages(), meta, caps)
      if (!plan.keep) return
      await backend.putMessage(meta, atts, plan.evict)
    } catch {
      // Private window, blocked or full storage: the session's memory keeps
      // the images; after a reload the viewer says they are gone.
    }
  }

  return {
    remember(lineId, atts) {
      const meta: SentMessageMeta = { lineId, seq: nextSeq(), bytes: sentBytes(atts), count: atts.length }
      const plan = planEviction(
        [...memory.values()].map((e) => e.meta),
        meta,
        caps,
      )
      for (const m of plan.evict) memory.delete(m.lineId)
      if (plan.keep) memory.set(lineId, { meta, atts })
      return persist(meta, atts)
    },

    async lookup(lineId, index, record) {
      const own = memory.get(lineId)?.atts[index]
      if (own && own.name === record.name) return { state: 'stored', attachment: own }
      try {
        const backend = await options.backend()
        if (backend) {
          const stored = parseSentAttachment(await backend.getAttachment(lineId, index))
          if (stored && stored.name === record.name) return { state: 'stored', attachment: stored }
        }
      } catch {
        // Storage unreadable: said as gone, below.
      }
      return { state: 'gone', gone: goneView(record) }
    },

    forgetMemory() {
      memory.clear()
    },
  }
}

// ── IndexedDB ────────────────────────────────────────────────────────

const DB_NAME = 'roshera.blackboard.sent-attachments'
const DB_VERSION = 1
const MESSAGES = 'messages'
const ATTACHMENTS = 'attachments'

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error ?? new Error('IndexedDB request failed'))
  })
}

function openDb(factory: IDBFactory): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = factory.open(DB_NAME, DB_VERSION)
    req.onupgradeneeded = () => {
      const db = req.result
      if (!db.objectStoreNames.contains(MESSAGES)) db.createObjectStore(MESSAGES, { keyPath: 'lineId' })
      if (!db.objectStoreNames.contains(ATTACHMENTS)) db.createObjectStore(ATTACHMENTS, { keyPath: ['lineId', 'index'] })
    }
    req.onsuccess = () => {
      const db = req.result
      // A newer version opened elsewhere: let it upgrade; this tab's next
      // access fails, is caught, and says the images are gone.
      db.onversionchange = () => db.close()
      resolve(db)
    }
    req.onerror = () => reject(req.error ?? new Error('IndexedDB did not open'))
    req.onblocked = () => reject(new Error('IndexedDB is blocked by another tab'))
  })
}

function isMeta(raw: unknown): raw is SentMessageMeta {
  if (typeof raw !== 'object' || raw === null) return false
  const m = raw as Record<string, unknown>
  return (
    typeof m.lineId === 'string' &&
    typeof m.seq === 'number' &&
    typeof m.bytes === 'number' &&
    Number.isInteger(m.count) &&
    (m.count as number) >= 0
  )
}

/** The IndexedDB backend: one store of message metas (listed for
 *  eviction, never carrying images) and one of attachments keyed
 *  [line id, index]. */
function indexedDbBackend(db: IDBDatabase): SentStoreBackend {
  return {
    async listMessages() {
      const tx = db.transaction(MESSAGES, 'readonly')
      const all = await request(tx.objectStore(MESSAGES).getAll())
      return all.filter(isMeta)
    },
    async getAttachment(lineId, index) {
      const tx = db.transaction(ATTACHMENTS, 'readonly')
      const row = (await request(tx.objectStore(ATTACHMENTS).get([lineId, index]))) as
        | { attachment?: unknown }
        | undefined
      return row?.attachment
    },
    putMessage(meta, atts, evict) {
      return new Promise((resolve, reject) => {
        const tx = db.transaction([MESSAGES, ATTACHMENTS], 'readwrite')
        tx.oncomplete = () => resolve()
        tx.onerror = () => reject(tx.error ?? new Error('IndexedDB write failed'))
        tx.onabort = () => reject(tx.error ?? new Error('IndexedDB write aborted'))
        const messages = tx.objectStore(MESSAGES)
        const attachments = tx.objectStore(ATTACHMENTS)
        for (const old of evict) {
          messages.delete(old.lineId)
          for (let i = 0; i < old.count; i++) attachments.delete([old.lineId, i])
        }
        atts.forEach((attachment, index) => attachments.put({ lineId: meta.lineId, index, attachment }))
        messages.put(meta)
      })
    },
  }
}

let dbBackend: Promise<SentStoreBackend | null> | null = null

/** This browser's IndexedDB, opened once; `null` where there is none or it
 *  cannot be opened (a failed open is not retried this session). */
function browserBackend(): Promise<SentStoreBackend | null> {
  dbBackend ??= (async () => {
    try {
      if (typeof indexedDB === 'undefined') return null
      return indexedDbBackend(await openDb(indexedDB))
    } catch {
      return null
    }
  })()
  return dbBackend
}

/** The app's store of sent attachments. */
export const sentAttachmentStore: SentAttachmentStore = createSentAttachmentStore({ backend: browserBackend })
