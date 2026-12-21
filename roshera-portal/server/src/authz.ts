// The one place that decides who may see and do what. Every route that touches an account, a job,
// a file, a quote or a message gets its permission from a function here, and the services accept
// only the access objects these functions return -- so a route cannot reach a job's data without
// passing through this module first.
//
// The rules (v1):
//   - A job, its files, quotes and messages are visible to: the client who owns it; the vendors the
//     client sent it to, each seeing ONLY its own quote and thread and never another vendor; admins.
//   - Admins read everything. In a job they act only as its poster, and only on a job Roshera
//     posted in a client's name: edit it, add or remove its files, send it to shops. They never
//     quote, accept, cancel, close or write in a conversation.
//   - Only admins add people (invitations), read the portal's figures, or post a job for a client.
//   - Pending and suspended accounts get nothing but their own account status.
//   - Clients see only approved vendors in the directory.
//   - Anything a caller may not see answers 404, exactly like something that does not exist.

import { and, eq, type SQL } from 'drizzle-orm';
import type { MiddlewareHandler } from 'hono';
import type { Actor, AppEnv } from './context.js';
import type { PortalEvent } from './events.js';
import type { DbOrTx } from './db/client.js';
import {
  jobFiles,
  jobs,
  jobVendors,
  messages,
  profiles,
  users,
  type JobFileRow,
  type JobRow,
  type JobVendorRow,
  type MessageRow,
  type Role,
} from './db/schema.js';
import { AppError, forbidden, notFound } from './lib/errors.js';

// ── Who is asking ────────────────────────────────────────────────────────────

export function loadActor(db: DbOrTx, userId: string): Actor | null {
  const row = db
    .select({
      id: users.id,
      email: users.email,
      emailVerifiedAt: users.emailVerifiedAt,
      role: profiles.role,
      status: profiles.status,
      fullName: profiles.fullName,
      company: profiles.company,
    })
    .from(users)
    .innerJoin(profiles, eq(profiles.id, users.id))
    .where(eq(users.id, userId))
    .get();
  if (row === undefined) return null;
  return {
    id: row.id,
    email: row.email,
    emailVerified: row.emailVerifiedAt !== null,
    role: row.role,
    status: row.status,
    fullName: row.fullName,
    company: row.company,
  };
}

/** Signed in, any account status (the account screens of pending and suspended users use this). */
export const requireSignedIn: MiddlewareHandler<AppEnv> = async (c, next) => {
  if (c.get('actor') === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
  await next();
};

/** Signed in AND approved. Every route that shows or changes portal data sits behind this. */
export const requireApproved: MiddlewareHandler<AppEnv> = async (c, next) => {
  const actor = c.get('actor');
  if (actor === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
  if (actor.status === 'pending') {
    throw new AppError(403, 'account_pending', 'Your account is waiting for approval.');
  }
  if (actor.status === 'suspended') {
    throw new AppError(403, 'account_suspended', 'Your account is suspended.');
  }
  await next();
};

/** The approved actor of a request that passed `requireApproved`. */
export function approvedActor(c: { get(key: 'actor'): Actor | null }): Actor {
  const actor = c.get('actor');
  if (actor === null || actor.status !== 'approved') {
    throw new AppError(401, 'not_signed_in', 'Sign in first.');
  }
  return actor;
}

export function requireRole(actor: Actor, ...roles: Role[]): void {
  if (!roles.includes(actor.role)) throw forbidden('Your account type cannot do this.');
}

// ── Jobs ─────────────────────────────────────────────────────────────────────

export type ClientJobAccess = { kind: 'client'; actor: Actor; job: JobRow };
export type VendorJobAccess = { kind: 'vendor'; actor: Actor; job: JobRow; link: JobVendorRow };
export type AdminJobAccess = { kind: 'admin'; actor: Actor; job: JobRow };
export type JobAccess = ClientJobAccess | VendorJobAccess | AdminJobAccess;

/** What `actor` may know about a job, or null when the job is invisible to them. */
export function jobAccess(db: DbOrTx, actor: Actor, jobId: string): JobAccess | null {
  if (actor.status !== 'approved') return null;
  const job = db.select().from(jobs).where(eq(jobs.id, jobId)).get();
  if (job === undefined) return null;
  switch (actor.role) {
    case 'admin':
      return { kind: 'admin', actor, job };
    case 'client':
      if (job.clientId !== actor.id) return null;
      return { kind: 'client', actor, job };
    case 'vendor': {
      const link = db
        .select()
        .from(jobVendors)
        .where(and(eq(jobVendors.jobId, jobId), eq(jobVendors.vendorId, actor.id)))
        .get();
      if (link === undefined) return null;
      return { kind: 'vendor', actor, job, link };
    }
  }
}

export function requireJobAccess(db: DbOrTx, actor: Actor, jobId: string): JobAccess {
  const access = jobAccess(db, actor, jobId);
  if (access === null) throw notFound('Job not found.');
  return access;
}

export function requireClientJob(db: DbOrTx, actor: Actor, jobId: string): ClientJobAccess {
  const access = requireJobAccess(db, actor, jobId);
  if (access.kind !== 'client') throw forbidden('Only the client who owns this job can do this.');
  return access;
}

/** The admin acting as the poster of a job Roshera posted in a client's name. */
export type PosterAdminJobAccess = { kind: 'poster_admin'; actor: Actor; job: JobRow };
/** Who may shape a job and send it to shops: its client, or the admin on a job Roshera posted for them. */
export type PosterJobAccess = ClientJobAccess | PosterAdminJobAccess;

/** A job an admin created in a client's name (rather than one the client created). */
export function postedByRoshera(job: JobRow): boolean {
  return job.createdBy !== null && job.createdBy !== job.clientId;
}

export function requirePosterJob(db: DbOrTx, actor: Actor, jobId: string): PosterJobAccess {
  const access = requireJobAccess(db, actor, jobId);
  if (access.kind === 'client') return access;
  if (access.kind === 'admin' && postedByRoshera(access.job)) return { kind: 'poster_admin', actor: access.actor, job: access.job };
  if (access.kind === 'admin') throw forbidden('Admins can change only the jobs Roshera posted for a client.');
  throw forbidden('Only the client who owns this job can do this.');
}

export function requireVendorJob(db: DbOrTx, actor: Actor, jobId: string): VendorJobAccess {
  const access = requireJobAccess(db, actor, jobId);
  if (access.kind !== 'vendor') throw forbidden('Only a shop this job was sent to can do this.');
  return access;
}

/**
 * Which vendor's quotes and threads the caller may see on this job: one vendor (a vendor sees
 * only itself) or every vendor (the owning client and admins).
 */
export function vendorScope(access: JobAccess): { only: string } | 'all' {
  return access.kind === 'vendor' ? { only: access.actor.id } : 'all';
}

// ── Threads (one per job and vendor) ─────────────────────────────────────────

export type ThreadAccess = { job: JobAccess; vendorId: string; canWrite: boolean };

export function threadAccess(db: DbOrTx, actor: Actor, jobId: string, vendorId: string): ThreadAccess | null {
  const job = jobAccess(db, actor, jobId);
  if (job === null) return null;
  if (job.kind === 'vendor') {
    if (vendorId !== actor.id) return null;
    return { job, vendorId, canWrite: true };
  }
  const link = db
    .select({ vendorId: jobVendors.vendorId })
    .from(jobVendors)
    .where(and(eq(jobVendors.jobId, jobId), eq(jobVendors.vendorId, vendorId)))
    .get();
  if (link === undefined) return null;
  return { job, vendorId, canWrite: job.kind === 'client' };
}

export function requireThreadAccess(db: DbOrTx, actor: Actor, jobId: string, vendorId: string): ThreadAccess {
  const access = threadAccess(db, actor, jobId, vendorId);
  if (access === null) throw notFound('Conversation not found.');
  return access;
}

/** The two people in a thread: the job's client and the vendor. Admins read but are not parties. */
export function threadParties(job: JobRow, vendorId: string): { clientId: string; vendorId: string } {
  return { clientId: job.clientId, vendorId };
}


/**
 * Messages that count towards a reader's unread totals across their job list: a vendor's own
 * threads only. (A client's list is already limited to the client's own jobs.)
 */
export function unreadScope(actor: { id: string; role: Role }): SQL | undefined {
  return actor.role === 'vendor' ? eq(messages.vendorId, actor.id) : undefined;
}

// ── Files ────────────────────────────────────────────────────────────────────

/** A job file is visible to whoever can see its job. */
export function jobFileAccess(db: DbOrTx, actor: Actor, fileId: string): { file: JobFileRow; job: JobAccess } | null {
  const file = db.select().from(jobFiles).where(eq(jobFiles.id, fileId)).get();
  if (file === undefined) return null;
  const job = jobAccess(db, actor, file.jobId);
  if (job === null) return null;
  return { file, job };
}

/** A message attachment is visible only inside its own thread, not to everyone on the job. */
export function attachmentAccess(db: DbOrTx, actor: Actor, messageId: string): MessageRow | null {
  const message = db.select().from(messages).where(eq(messages.id, messageId)).get();
  if (message === undefined || message.attachmentStorageName === null) return null;
  const thread = threadAccess(db, actor, message.jobId, message.vendorId);
  if (thread === null) return null;
  return message;
}

// ── Directory ────────────────────────────────────────────────────────────────

/** Clients (to choose shops) and admins (to manage them) may browse the vendor directory. */
export function requireDirectoryAccess(actor: Actor): void {
  requireRole(actor, 'client', 'admin');
}

/** The shops a client may see in the directory and send jobs to: approved vendor accounts. */
export function directoryCondition(): SQL | undefined {
  return and(eq(profiles.role, 'vendor'), eq(profiles.status, 'approved'));
}

// ── Live events ──────────────────────────────────────────────────────────────

/**
 * Checked for every event before it is written to a user's stream: an event about a quote or a
 * thread reaches only the people who can open that thread; a job event only those who can open
 * the job. Services may publish to everyone on a job; this filter decides who actually hears it.
 */
export function canReceive(db: DbOrTx, actor: Actor, event: PortalEvent): boolean {
  switch (event.kind) {
    case 'account':
      return true;
    case 'accounts':
      return actor.role === 'admin';
    case 'job':
      return jobAccess(db, actor, event.jobId) !== null;
    case 'quote':
    case 'message':
      return threadAccess(db, actor, event.jobId, event.vendorId) !== null;
  }
}
