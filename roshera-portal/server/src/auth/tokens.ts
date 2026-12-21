import { and, eq, isNull } from 'drizzle-orm';
import type { DbOrTx } from '../db/client.js';
import { tokens, type TokenPurpose } from '../db/schema.js';
import { randomToken, sha256 } from './crypto.js';

const HOUR = 60 * 60 * 1000;
export const TOKEN_TTL_MS: Record<TokenPurpose, number> = {
  verify_email: 48 * HOUR,
  reset_password: 1 * HOUR,
  invite: 7 * 24 * HOUR,
};

/** Issue a single-use token; earlier unused tokens of the same purpose stop working. */
export function issueToken(db: DbOrTx, userId: string, purpose: TokenPurpose, now: number): string {
  retireTokens(db, userId, purpose, now);
  const token = randomToken();
  db.insert(tokens)
    .values({ hash: sha256(token), userId, purpose, createdAt: now, expiresAt: now + TOKEN_TTL_MS[purpose] })
    .run();
  return token;
}

/** Retire every unused token of `purpose` for a user (a password set another way ends an invitation). */
export function retireTokens(db: DbOrTx, userId: string, purpose: TokenPurpose, now: number): void {
  db.update(tokens)
    .set({ usedAt: now })
    .where(and(eq(tokens.userId, userId), eq(tokens.purpose, purpose), isNull(tokens.usedAt)))
    .run();
}

/** Check a token without spending it: who it belongs to, or why it does not work. */
export function peekToken(db: DbOrTx, token: string, purpose: TokenPurpose, now: number): ConsumeResult {
  if (token.length < 20 || token.length > 100) return { ok: false, reason: 'invalid' };
  const row = db.select().from(tokens).where(eq(tokens.hash, sha256(token))).get();
  if (row === undefined || row.purpose !== purpose) return { ok: false, reason: 'invalid' };
  if (row.usedAt !== null) return { ok: false, reason: 'used' };
  if (row.expiresAt <= now) return { ok: false, reason: 'expired' };
  return { ok: true, userId: row.userId };
}

export type ConsumeResult = { ok: true; userId: string } | { ok: false; reason: 'invalid' | 'expired' | 'used' };

/** Spend a token. Call inside the transaction that acts on it, so it is used exactly once. */
export function consumeToken(db: DbOrTx, token: string, purpose: TokenPurpose, now: number): ConsumeResult {
  if (token.length < 20 || token.length > 100) return { ok: false, reason: 'invalid' };
  const hash = sha256(token);
  const row = db.select().from(tokens).where(eq(tokens.hash, hash)).get();
  if (row === undefined || row.purpose !== purpose) return { ok: false, reason: 'invalid' };
  if (row.usedAt !== null) return { ok: false, reason: 'used' };
  if (row.expiresAt <= now) return { ok: false, reason: 'expired' };
  db.update(tokens).set({ usedAt: now }).where(eq(tokens.hash, hash)).run();
  return { ok: true, userId: row.userId };
}
