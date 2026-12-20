import { eq, lt } from 'drizzle-orm';
import type { Db, DbOrTx } from '../db/client.js';
import { sessions } from '../db/schema.js';
import { randomToken, sha256 } from './crypto.js';

const DAY = 24 * 60 * 60 * 1000;
/** A session lives 14 days from its last use... */
export const SESSION_IDLE_MS = 14 * DAY;
/** ...and never longer than 60 days from sign-in. */
export const SESSION_MAX_MS = 60 * DAY;
/** Extend at most once a day, so reads do not write on every request. */
const EXTEND_AFTER_MS = DAY;

export function createSession(db: Db, userId: string, now: number): { token: string; expiresAt: number } {
  const token = randomToken();
  const expiresAt = now + SESSION_IDLE_MS;
  db.insert(sessions).values({ id: sha256(token), userId, createdAt: now, expiresAt }).run();
  return { token, expiresAt };
}

/**
 * The user id behind a cookie token, or null when the session is unknown or expired (an expired
 * row is deleted). Extends a live session's idle window, capped at the absolute maximum.
 */
export function resolveSession(db: Db, token: string, now: number): { userId: string; expiresAt: number } | null {
  const id = sha256(token);
  const row = db.select().from(sessions).where(eq(sessions.id, id)).get();
  if (row === undefined) return null;
  if (row.expiresAt <= now) {
    db.delete(sessions).where(eq(sessions.id, id)).run();
    return null;
  }
  const wanted = Math.min(now + SESSION_IDLE_MS, row.createdAt + SESSION_MAX_MS);
  if (wanted - row.expiresAt >= EXTEND_AFTER_MS) {
    db.update(sessions).set({ expiresAt: wanted }).where(eq(sessions.id, id)).run();
    return { userId: row.userId, expiresAt: wanted };
  }
  return { userId: row.userId, expiresAt: row.expiresAt };
}

export function destroySession(db: Db, token: string): void {
  db.delete(sessions).where(eq(sessions.id, sha256(token))).run();
}

export function destroyUserSessions(db: DbOrTx, userId: string): void {
  db.delete(sessions).where(eq(sessions.userId, userId)).run();
}

export function pruneExpiredSessions(db: Db, now: number): void {
  db.delete(sessions).where(lt(sessions.expiresAt, now)).run();
}
