import { createHash, randomBytes } from 'node:crypto';

/** 256 random bits, URL-safe: session cookies and emailed tokens. */
export function randomToken(): string {
  return randomBytes(32).toString('base64url');
}

/** Random name for a stored file: 128 bits as hex, no extension, nothing from the upload. */
export function randomStorageName(): string {
  return randomBytes(16).toString('hex');
}

export function sha256(value: string): string {
  return createHash('sha256').update(value).digest('hex');
}
