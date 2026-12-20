import { createReadStream, createWriteStream, mkdirSync } from 'node:fs';
import { rename, rm, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { Readable } from 'node:stream';
import { finished } from 'node:stream/promises';
import type { ReadableStream as WebReadableStream } from 'node:stream/web';
import { randomStorageName } from '../auth/crypto.js';
import type { Config } from '../config.js';
import type { FileKind } from '../db/schema.js';
import { AppError, badRequest } from '../lib/errors.js';

// Uploaded files live under DATA_DIR/files with random names and no extension, outside anything
// the web server serves. They are read back only by the download routes, after authorisation.

const KIND_BY_EXTENSION: Record<string, FileKind> = {
  step: 'model',
  stp: 'model',
  iges: 'model',
  igs: 'model',
  stl: 'model',
  pdf: 'drawing',
  dxf: 'drawing',
  dwg: 'drawing',
  png: 'image',
  jpg: 'image',
  jpeg: 'image',
};

export const ALLOWED_EXTENSIONS = Object.keys(KIND_BY_EXTENSION);

/** The last extension, lower-cased ("Part.v2.STEP" -> "step"), or null. */
export function extensionOf(fileName: string): string | null {
  const dot = fileName.lastIndexOf('.');
  if (dot <= 0 || dot === fileName.length - 1) return null;
  return fileName.slice(dot + 1).toLowerCase();
}

/**
 * A display name safe to store and to send back in a header: no folders, no control characters,
 * no quotes or backslashes, at most 180 characters with the extension kept.
 */
export function cleanFileName(raw: string): string {
  const base = raw.split(/[\\/]/).pop() ?? '';
  let name = base.replace(/[\u0000-\u001f\u007f"<>|:*?]/g, '_').replace(/\s+/g, ' ').trim();
  name = name.replace(/^\.+/, '');
  if (name.length > 180) {
    const ext = extensionOf(name);
    const tail = ext === null ? '' : `.${ext}`;
    name = name.slice(0, 180 - tail.length) + tail;
  }
  return name;
}

export interface StoredUpload {
  storageName: string;
  fileName: string;
  sizeBytes: number;
  kind: FileKind;
}

export function checkUploadName(rawName: string | undefined): { fileName: string; kind: FileKind } {
  if (rawName === undefined || rawName.trim() === '') throw badRequest('missing_name', 'The file needs a name.');
  const fileName = cleanFileName(rawName);
  const ext = extensionOf(fileName);
  const kind = ext === null ? undefined : KIND_BY_EXTENSION[ext];
  if (kind === undefined) {
    throw new AppError(
      415,
      'file_type',
      `This file type is not accepted. Use ${ALLOWED_EXTENSIONS.map((e) => `.${e}`).join(' ')}.`,
    );
  }
  return { fileName, kind };
}

/** Past the limit nothing more is written; up to this much more is read and dropped so the client
 * still receives a clean 413 instead of a reset connection. Beyond it the connection is cut. */
const DISCARD_MAX_BYTES = 64 * 1024 * 1024;

async function discardRest(reader: ReadableStreamDefaultReader<Uint8Array>): Promise<void> {
  let dropped = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    dropped += value.byteLength;
    if (dropped > DISCARD_MAX_BYTES) {
      await reader.cancel();
      return;
    }
  }
}

function tooLarge(config: Config): AppError {
  return new AppError(413, 'file_too_large', `Files can be at most ${config.maxFileBytes / (1024 * 1024)} MB.`);
}

/**
 * Stream a request body to disk under a random name, counting bytes: the upload stops the moment
 * it passes the limit, and a partial file is deleted on any failure.
 */
export async function receiveUpload(
  config: Config,
  rawName: string | undefined,
  declaredLength: string | undefined,
  body: ReadableStream<Uint8Array> | null,
): Promise<StoredUpload> {
  const { fileName, kind } = checkUploadName(rawName);
  if (declaredLength !== undefined && /^\d+$/.test(declaredLength) && Number(declaredLength) > config.maxFileBytes) {
    // Refused before anything is written. The body is still read and dropped (up to a cap) so
    // the connection stays usable and the client sees the 413 rather than a reset.
    if (body !== null) await discardRest(body.getReader());
    throw tooLarge(config);
  }
  if (body === null) throw badRequest('empty_file', 'The file is empty.');

  mkdirSync(config.filesDir, { recursive: true });
  const storageName = randomStorageName();
  const finalPath = join(config.filesDir, storageName);
  const partPath = `${finalPath}.part`;
  const out = createWriteStream(partPath, { flags: 'wx', mode: 0o600 });
  // Write errors surface through `finished` below; this listener only stops an unhandled 'error'.
  out.on('error', () => undefined);

  let size = 0;
  const reader = body.getReader();
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > config.maxFileBytes) {
        await discardRest(reader);
        throw tooLarge(config);
      }
      if (!out.write(value)) await new Promise<void>((resolve) => out.once('drain', resolve));
    }
    out.end();
    await finished(out);
    if (size === 0) throw badRequest('empty_file', 'The file is empty.');
    await rename(partPath, finalPath);
  } catch (err) {
    out.destroy();
    await finished(out).catch(() => undefined);
    await rm(partPath, { force: true });
    await rm(finalPath, { force: true });
    if (err instanceof AppError) throw err;
    throw new AppError(400, 'upload_failed', 'The upload did not finish. Try again.');
  }
  return { storageName, fileName, sizeBytes: size, kind };
}

/** Delete a stored file (after its database row is gone, or when the row could not be written). */
export async function removeStored(config: Config, storageName: string): Promise<void> {
  await rm(join(config.filesDir, storageName), { force: true });
}

const CONTENT_TYPES: Record<string, string> = {
  pdf: 'application/pdf',
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
};

function contentDisposition(fileName: string): string {
  const ascii = fileName.replace(/[^\x20-\x7e]/g, '_').replace(/["\\]/g, '_');
  return `attachment; filename="${ascii}"; filename*=UTF-8''${encodeURIComponent(fileName)}`;
}

/**
 * A download response for a stored file: always an attachment (never shown inline in the portal's
 * own origin), never sniffed, never cached by shared caches, and sandboxed if opened anyway.
 */
export async function downloadResponse(config: Config, storageName: string, fileName: string): Promise<Response> {
  const path = join(config.filesDir, storageName);
  let size: number;
  try {
    size = (await stat(path)).size;
  } catch {
    throw new AppError(410, 'file_missing', 'This file is missing from storage. Ask an admin to restore it.');
  }
  const ext = extensionOf(fileName);
  const type = (ext !== null ? CONTENT_TYPES[ext] : undefined) ?? 'application/octet-stream';
  const stream = Readable.toWeb(createReadStream(path)) as WebReadableStream<Uint8Array>;
  return new Response(stream as unknown as ReadableStream<Uint8Array>, {
    headers: {
      'Content-Type': type,
      'Content-Length': String(size),
      'Content-Disposition': contentDisposition(fileName),
      'X-Content-Type-Options': 'nosniff',
      'Cache-Control': 'private, no-store',
      'Content-Security-Policy': "default-src 'none'; sandbox",
    },
  });
}
