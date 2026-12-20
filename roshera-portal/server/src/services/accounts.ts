import { randomUUID } from 'node:crypto';
import { eq } from 'drizzle-orm';
import { decoyHash, hashPassword, verifyPassword } from '../auth/password.js';
import { createSession, destroySession, destroyUserSessions } from '../auth/sessions.js';
import { consumeToken, issueToken, type ConsumeResult } from '../auth/tokens.js';
import type { Actor, Deps } from '../context.js';
import type { Db } from '../db/client.js';
import { profiles, users, vendors, type Process, type Role } from '../db/schema.js';
import { AppError, badRequest, conflict } from '../lib/errors.js';
import { mails } from '../mail/templates.js';

export interface VendorDetails {
  processes: Process[];
  materials: string[];
  city: string;
  capabilityNote: string;
}

export interface SignupInput {
  email: string;
  password: string;
  fullName: string;
  company: string;
  phone: string;
  role: 'client' | 'vendor';
  vendor?: VendorDetails | undefined;
}

export interface AccountView {
  id: string;
  email: string;
  emailVerified: boolean;
  role: Role;
  status: Actor['status'];
  fullName: string;
  company: string;
  phone: string;
  createdAt: string;
  vendor: VendorDetails | null;
}

function link(deps: Deps, path: string): string {
  return new URL(path, deps.config.portalUrl).toString();
}

function tooMany(retryAfter: number): AppError {
  return new AppError(429, 'rate_limited', `Too many attempts. Try again in ${Math.ceil(retryAfter / 60)} minutes.`);
}

function checkMailLimit(deps: Deps, ip: string): void {
  const now = deps.now();
  const key = `mail:${ip}`;
  if (deps.limiters.mailPerIp.isLimited(key, now)) throw tooMany(deps.limiters.mailPerIp.retryAfterSeconds(key, now));
  deps.limiters.mailPerIp.record(key, now);
}

/**
 * Create a pending account and mail a verification link. An email that already has an account
 * gets a "you already have an account" mail instead, and the caller sees the same answer either
 * way, so sign-up cannot be used to find out who is registered.
 */
export async function signup(deps: Deps, input: SignupInput, ip: string): Promise<void> {
  checkMailLimit(deps, ip);
  const existing = deps.db.select({ id: users.id }).from(users).where(eq(users.email, input.email)).get();
  if (existing !== undefined) {
    deps.mailer.send(mails.alreadyRegistered(input.email, link(deps, '/signin'), link(deps, '/forgot-password')));
    return;
  }
  const passwordHash = await hashPassword(input.password);
  const now = deps.now();
  const id = randomUUID();
  let token: string;
  try {
    token = deps.db.transaction((tx) => {
      tx.insert(users).values({ id, email: input.email, passwordHash, emailVerifiedAt: null, createdAt: now }).run();
      tx.insert(profiles)
        .values({
          id,
          role: input.role,
          status: 'pending',
          fullName: input.fullName,
          company: input.company,
          phone: input.phone,
          createdAt: now,
          updatedAt: now,
        })
        .run();
      if (input.role === 'vendor') {
        if (input.vendor === undefined) throw badRequest('invalid_input', 'Shops must give their processes and city.');
        tx.insert(vendors).values({ profileId: id, ...input.vendor }).run();
      }
      return issueToken(tx, id, 'verify_email', now);
    });
  } catch (err) {
    // Two sign-ups for one address at the same moment: the second hits the unique email index.
    if (err instanceof Error && /UNIQUE constraint failed: users\.email/.test(err.message)) {
      deps.mailer.send(mails.alreadyRegistered(input.email, link(deps, '/signin'), link(deps, '/forgot-password')));
      return;
    }
    throw err;
  }
  deps.mailer.send(mails.verifyEmail(input.email, link(deps, `/verify-email?token=${token}`)));
  deps.log.info('account created', { userId: id, role: input.role });
}

function tokenError(result: Exclude<ConsumeResult, { ok: true }>): AppError {
  switch (result.reason) {
    case 'expired':
      return badRequest('token_expired', 'This link has expired. Ask for a new one.');
    case 'used':
      return badRequest('token_used', 'This link has already been used.');
    case 'invalid':
      return badRequest('token_invalid', 'This link is not valid.');
  }
}

export function verifyEmail(deps: Deps, token: string): void {
  const now = deps.now();
  deps.db.transaction((tx) => {
    const result = consumeToken(tx, token, 'verify_email', now);
    if (!result.ok) throw tokenError(result);
    tx.update(users).set({ emailVerifiedAt: now }).where(eq(users.id, result.userId)).run();
  });
}

export function resendVerification(deps: Deps, actor: Actor, ip: string): void {
  if (actor.emailVerified) throw conflict('already_verified', 'Your email is already confirmed.');
  checkMailLimit(deps, ip);
  const token = issueToken(deps.db, actor.id, 'verify_email', deps.now());
  deps.mailer.send(mails.verifyEmail(actor.email, link(deps, `/verify-email?token=${token}`)));
}

/** Check the password and open a session. Failed attempts are limited per email and per address. */
export async function login(
  deps: Deps,
  email: string,
  password: string,
  ip: string,
): Promise<{ token: string; expiresAt: number }> {
  const { loginPerEmail, loginPerIp } = deps.limiters;
  const emailKey = `login:${email}`;
  const ipKey = `login-ip:${ip}`;
  const start = deps.now();
  if (loginPerEmail.isLimited(emailKey, start)) throw tooMany(loginPerEmail.retryAfterSeconds(emailKey, start));
  if (loginPerIp.isLimited(ipKey, start)) throw tooMany(loginPerIp.retryAfterSeconds(ipKey, start));

  const user = deps.db.select().from(users).where(eq(users.email, email)).get();
  const ok = await verifyPassword(user?.passwordHash ?? (await decoyHash()), password);
  const now = deps.now();
  if (user === undefined || !ok) {
    loginPerEmail.record(emailKey, now);
    loginPerIp.record(ipKey, now);
    throw new AppError(401, 'bad_credentials', 'Wrong email or password.');
  }
  loginPerEmail.reset(emailKey);
  return createSession(deps.db, user.id, now);
}

export function logout(deps: Deps, token: string): void {
  destroySession(deps.db, token);
}

/** Always answers the same; mails a reset link only when the account exists. */
export function forgotPassword(deps: Deps, email: string, ip: string): void {
  checkMailLimit(deps, ip);
  const user = deps.db.select({ id: users.id }).from(users).where(eq(users.email, email)).get();
  if (user === undefined) return;
  const token = issueToken(deps.db, user.id, 'reset_password', deps.now());
  deps.mailer.send(mails.resetPassword(email, link(deps, `/reset-password?token=${token}`)));
}

/** Set a new password from an emailed token; every session of the account is signed out. */
export async function resetPassword(deps: Deps, token: string, password: string): Promise<void> {
  const passwordHash = await hashPassword(password);
  const now = deps.now();
  deps.db.transaction((tx) => {
    const result = consumeToken(tx, token, 'reset_password', now);
    if (!result.ok) throw tokenError(result);
    tx.update(users).set({ passwordHash }).where(eq(users.id, result.userId)).run();
    // A reset link proves control of the mailbox, which also confirms the address.
    tx.update(users).set({ emailVerifiedAt: now }).where(eq(users.id, result.userId)).run();
    destroyUserSessions(tx, result.userId);
  });
}

/** Change the password while signed in; other sessions are signed out, this one is kept. */
export async function changePassword(
  deps: Deps,
  actor: Actor,
  currentPassword: string,
  newPassword: string,
): Promise<{ token: string; expiresAt: number }> {
  const user = deps.db.select().from(users).where(eq(users.id, actor.id)).get();
  if (user === undefined || !(await verifyPassword(user.passwordHash, currentPassword))) {
    throw new AppError(400, 'bad_credentials', 'Your current password is not right.', {
      currentPassword: 'Not your current password.',
    });
  }
  const passwordHash = await hashPassword(newPassword);
  const now = deps.now();
  deps.db.transaction((tx) => {
    tx.update(users).set({ passwordHash }).where(eq(users.id, actor.id)).run();
    destroyUserSessions(tx, actor.id);
  });
  return createSession(deps.db, actor.id, now);
}

export function accountView(deps: Deps, userId: string): AccountView | null {
  const row = deps.db
    .select({ user: users, profile: profiles, vendor: vendors })
    .from(users)
    .innerJoin(profiles, eq(profiles.id, users.id))
    .leftJoin(vendors, eq(vendors.profileId, users.id))
    .where(eq(users.id, userId))
    .get();
  if (row === undefined) return null;
  return {
    id: row.user.id,
    email: row.user.email,
    emailVerified: row.user.emailVerifiedAt !== null,
    role: row.profile.role,
    status: row.profile.status,
    fullName: row.profile.fullName,
    company: row.profile.company,
    phone: row.profile.phone,
    createdAt: new Date(row.profile.createdAt).toISOString(),
    vendor:
      row.vendor === null
        ? null
        : {
            processes: row.vendor.processes,
            materials: row.vendor.materials,
            city: row.vendor.city,
            capabilityNote: row.vendor.capabilityNote,
          },
  };
}

export interface ProfileUpdate {
  fullName: string;
  company: string;
  phone: string;
  vendor?: VendorDetails | undefined;
}

/**
 * Write name, company, phone and (for shops) capabilities. Shared by "my settings" and the admin
 * editor. The account type (client or shop) is fixed at sign-up.
 */
export function writeProfile(deps: Deps, userId: string, update: ProfileUpdate): void {
  const now = deps.now();
  deps.db.transaction((tx) => {
    const profile = tx.select().from(profiles).where(eq(profiles.id, userId)).get();
    if (profile === undefined) throw new AppError(404, 'not_found', 'Account not found.');
    if (profile.role !== 'vendor' && update.vendor !== undefined) {
      throw badRequest('invalid_input', 'Only shops have processes and materials.');
    }
    tx.update(profiles)
      .set({ fullName: update.fullName, company: update.company, phone: update.phone, updatedAt: now })
      .where(eq(profiles.id, userId))
      .run();
    if (profile.role === 'vendor' && update.vendor !== undefined) {
      tx.insert(vendors)
        .values({ profileId: userId, ...update.vendor })
        .onConflictDoUpdate({ target: vendors.profileId, set: { ...update.vendor } })
        .run();
    }
  });
}

/** Create an approved, verified admin account: used by `npm run create-admin` (and the tests). */
export async function createAdmin(
  db: Db,
  input: { email: string; password: string; fullName: string },
  now: number,
): Promise<string> {
  const existing = db.select({ id: users.id }).from(users).where(eq(users.email, input.email)).get();
  if (existing !== undefined) throw conflict('email_taken', `An account with ${input.email} already exists.`);
  const passwordHash = await hashPassword(input.password);
  const id = randomUUID();
  db.transaction((tx) => {
    tx.insert(users).values({ id, email: input.email, passwordHash, emailVerifiedAt: now, createdAt: now }).run();
    tx.insert(profiles)
      .values({
        id,
        role: 'admin',
        status: 'approved',
        fullName: input.fullName,
        company: 'Roshera',
        phone: '',
        createdAt: now,
        updatedAt: now,
      })
      .run();
  });
  return id;
}
