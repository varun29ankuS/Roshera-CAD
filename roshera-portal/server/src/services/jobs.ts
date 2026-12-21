import { randomUUID } from 'node:crypto';
import { and, desc, eq, inArray, isNull, max, ne, sql, type SQL } from 'drizzle-orm';
import {
  directoryCondition,
  postedByRoshera,
  unreadScope,
  vendorScope,
  type JobAccess,
  type PosterJobAccess,
  type VendorJobAccess,
} from '../authz.js';
import type { Actor, Deps } from '../context.js';
import type { DbOrTx } from '../db/client.js';
import {
  jobFiles,
  jobs,
  jobVendors,
  messages,
  profiles,
  quotes,
  users,
  vendors,
  type FileKind,
  type JobRow,
  type JobStatus,
  type JobVendorStatus,
  type Process,
  type QuoteStatus,
  type Role,
} from '../db/schema.js';
import { AppError, badRequest, conflict, forbidden, notFound } from '../lib/errors.js';
import { mails } from '../mail/templates.js';
import { allowedActions, clientCanEdit, STATUS_CHANGES, type JobAction } from '../rules.js';
import { minorToPrice } from '../validation.js';
import { removeStored, type StoredUpload } from './storage.js';

export interface JobInput {
  title: string;
  material: string;
  quantity: number;
  neededBy: string | null;
  notes: string;
}

const iso = (ms: number): string => new Date(ms).toISOString();

/**
 * The workspace address of a job, optionally with one conversation open. Mails sent before the
 * workspace pointed at /jobs/<id>; the web app still redirects those.
 */
export function jobLink(deps: Deps, jobId: string, threadVendorId?: string): string {
  const url = new URL('/', deps.config.portalUrl);
  url.searchParams.set('job', jobId);
  if (threadVendorId !== undefined) url.searchParams.set('thread', threadVendorId);
  return url.toString();
}

/** Today's calendar date in UTC, the reference for "needed by" and "valid until". */
export function today(deps: Deps): string {
  return new Date(deps.now()).toISOString().slice(0, 10);
}

function emailOf(db: DbOrTx, userId: string): string | null {
  return db.select({ email: users.email }).from(users).where(eq(users.id, userId)).get()?.email ?? null;
}

function linkedVendorIds(db: DbOrTx, jobId: string): string[] {
  return db
    .select({ id: jobVendors.vendorId })
    .from(jobVendors)
    .where(eq(jobVendors.jobId, jobId))
    .all()
    .map((r) => r.id);
}

/**
 * A change every shop on the job can see (details, files, status) moves each shop's own activity
 * time. A shop's activity never reads `jobs.updated_at`, which competing shops' quotes also move.
 */
function touchLinks(db: DbOrTx, jobId: string, now: number): void {
  db.update(jobVendors).set({ updatedAt: now }).where(eq(jobVendors.jobId, jobId)).run();
}

/** The client and every shop on a job: who may be told that something on it changed. */
export function jobParticipants(db: DbOrTx, job: JobRow): string[] {
  return [job.clientId, ...linkedVendorIds(db, job.id)];
}

// ── Create and edit ──────────────────────────────────────────────────────────

function insertJob(deps: Deps, clientId: string, createdBy: string, input: JobInput): { id: string } {
  if (input.neededBy !== null && input.neededBy < today(deps)) {
    throw new AppError(400, 'invalid_input', 'Some fields need attention.', { neededBy: 'This date has passed.' });
  }
  const now = deps.now();
  const id = randomUUID();
  deps.db
    .insert(jobs)
    .values({ id, clientId, ...input, status: 'draft', awardedVendorId: null, createdBy, createdAt: now, updatedAt: now })
    .run();
  // The client's other tabs, and admins watching the portal, see the new draft at once.
  deps.hub.publish([clientId], { kind: 'job', jobId: id });
  return { id };
}

export function createJob(deps: Deps, client: Actor, input: JobInput): { id: string } {
  return insertJob(deps, client.id, client.id, input);
}

/**
 * An admin posts a job in a client's name (a drawing that came by phone or WhatsApp): the job is
 * the client's own in every way, and records the admin who created it. Admin only (the route).
 */
export function createJobForClient(deps: Deps, admin: Actor, clientId: string, input: JobInput): { id: string } {
  const client = deps.db.select().from(profiles).where(eq(profiles.id, clientId)).get();
  if (client === undefined || client.role !== 'client' || client.status !== 'approved') {
    throw new AppError(400, 'invalid_input', 'Choose an approved client.', { clientId: 'Choose an approved client.' });
  }
  const created = insertJob(deps, clientId, admin.id, input);
  deps.log.info('job posted for client', { jobId: created.id, clientId, by: admin.id });
  return created;
}

export function updateJob(deps: Deps, access: PosterJobAccess, input: JobInput): void {
  if (!clientCanEdit(access.job.status)) throw conflict('job_locked', 'This job can no longer be edited.');
  if (input.neededBy !== null && input.neededBy !== access.job.neededBy && input.neededBy < today(deps)) {
    throw new AppError(400, 'invalid_input', 'Some fields need attention.', { neededBy: 'This date has passed.' });
  }
  deps.db
    .update(jobs)
    .set({ ...input, updatedAt: deps.now() })
    .where(and(eq(jobs.id, access.job.id), inArray(jobs.status, ['draft', 'open'])))
    .run();
  touchLinks(deps.db, access.job.id, deps.now());
  deps.hub.publish(jobParticipants(deps.db, access.job), { kind: 'job', jobId: access.job.id });
}

// ── Files ────────────────────────────────────────────────────────────────────

export interface FileView {
  id: string;
  fileName: string;
  sizeBytes: number;
  kind: FileKind;
  createdAt: string;
}

/** Attach an uploaded file to a job; the stored file is removed if the job cannot take it. */
export async function addJobFile(deps: Deps, access: PosterJobAccess, upload: StoredUpload): Promise<FileView> {
  const id = randomUUID();
  const now = deps.now();
  try {
    deps.db.transaction((tx) => {
      const job = tx.select({ status: jobs.status }).from(jobs).where(eq(jobs.id, access.job.id)).get();
      if (job === undefined || !clientCanEdit(job.status)) {
        throw conflict('job_locked', 'Files can be added only before the job is awarded.');
      }
      tx.insert(jobFiles)
        .values({ id, jobId: access.job.id, ...upload, uploadedBy: access.actor.id, createdAt: now })
        .run();
      tx.update(jobs).set({ updatedAt: now }).where(eq(jobs.id, access.job.id)).run();
      touchLinks(tx, access.job.id, now);
    });
  } catch (err) {
    await removeStored(deps.config, upload.storageName);
    throw err;
  }
  deps.hub.publish(jobParticipants(deps.db, access.job), { kind: 'job', jobId: access.job.id });
  return { id, fileName: upload.fileName, sizeBytes: upload.sizeBytes, kind: upload.kind, createdAt: iso(now) };
}

/** Remove a file from a draft (once shops have the job, its files stay as sent). */
export async function deleteJobFile(deps: Deps, access: PosterJobAccess, fileId: string): Promise<void> {
  if (access.job.status !== 'draft') {
    throw conflict('job_locked', 'Files can be removed only while the job is a draft.');
  }
  const file = deps.db
    .select()
    .from(jobFiles)
    .where(and(eq(jobFiles.id, fileId), eq(jobFiles.jobId, access.job.id)))
    .get();
  if (file === undefined) throw notFound('File not found.');
  deps.db.delete(jobFiles).where(eq(jobFiles.id, fileId)).run();
  await removeStored(deps.config, file.storageName);
  deps.hub.publish([access.job.clientId], { kind: 'job', jobId: access.job.id });
}

function filesOf(db: DbOrTx, jobId: string): FileView[] {
  return db
    .select()
    .from(jobFiles)
    .where(eq(jobFiles.jobId, jobId))
    .orderBy(jobFiles.createdAt)
    .all()
    .map((f) => ({ id: f.id, fileName: f.fileName, sizeBytes: f.sizeBytes, kind: f.kind, createdAt: iso(f.createdAt) }));
}

// ── Directory ────────────────────────────────────────────────────────────────

export interface DirectoryVendor {
  id: string;
  fullName: string;
  company: string;
  city: string;
  processes: Process[];
  materials: string[];
  capabilityNote: string;
}

/** Approved shops only, optionally by process and city (case-insensitive, part of the name). */
export function listDirectory(deps: Deps, filter: { process?: Process; city?: string }): DirectoryVendor[] {
  const rows = deps.db
    .select({ profile: profiles, vendor: vendors })
    .from(profiles)
    .innerJoin(vendors, eq(vendors.profileId, profiles.id))
    .where(directoryCondition())
    .orderBy(profiles.company)
    .all();
  const city = filter.city?.trim().toLowerCase();
  return rows
    .filter((r) => filter.process === undefined || r.vendor.processes.includes(filter.process))
    .filter((r) => city === undefined || city === '' || r.vendor.city.toLowerCase().includes(city))
    .map((r) => ({
      id: r.profile.id,
      fullName: r.profile.fullName,
      company: r.profile.company,
      city: r.vendor.city,
      processes: r.vendor.processes,
      materials: r.vendor.materials,
      capabilityNote: r.vendor.capabilityNote,
    }));
}

// ── Send to shops ────────────────────────────────────────────────────────────

/** Send a job to approved shops. A draft becomes open; shops already on the job are left as they are. */
export function sendJob(deps: Deps, access: PosterJobAccess, vendorIds: string[]): { added: string[] } {
  const now = deps.now();
  const wanted = [...new Set(vendorIds)];
  const added = deps.db.transaction((tx) => {
    const job = tx.select().from(jobs).where(eq(jobs.id, access.job.id)).get();
    if (job === undefined) throw notFound('Job not found.');
    if (job.status !== 'draft' && job.status !== 'open') {
      throw conflict('job_locked', 'This job has been awarded or closed; it cannot go to more shops.');
    }
    const eligible = new Set(
      tx
        .select({ id: profiles.id })
        .from(profiles)
        .where(and(inArray(profiles.id, wanted), directoryCondition()))
        .all()
        .map((r) => r.id),
    );
    const unavailable = wanted.filter((id) => !eligible.has(id));
    if (unavailable.length > 0) {
      throw badRequest('vendor_unavailable', 'One or more chosen shops are not available. Refresh and choose again.');
    }
    const existing = new Set(linkedVendorIds(tx, job.id));
    const fresh = wanted.filter((id) => !existing.has(id));
    for (const vendorId of fresh) {
      tx.insert(jobVendors).values({ jobId: job.id, vendorId, status: 'invited', invitedAt: now, updatedAt: now }).run();
    }
    tx.update(jobs).set({ status: 'open', updatedAt: now }).where(eq(jobs.id, job.id)).run();
    return fresh;
  });
  for (const vendorId of added) {
    const email = emailOf(deps.db, vendorId);
    if (email !== null) deps.mailer.send(mails.jobSent(email, access.job.title, jobLink(deps, access.job.id)));
  }
  deps.hub.publish(added, { kind: 'job', jobId: access.job.id });
  deps.hub.publish([access.job.clientId], { kind: 'job', jobId: access.job.id });
  return { added };
}

// ── Status ───────────────────────────────────────────────────────────────────

export function changeStatus(deps: Deps, access: JobAccess, status: keyof typeof STATUS_CHANGES): void {
  const rule = STATUS_CHANGES[status];
  if (access.kind === 'admin') throw forbidden('Admins can view jobs but not change them.');
  if (rule.by === 'client' && access.kind !== 'client') throw forbidden('Only the client can do this.');
  if (rule.by === 'awarded_vendor' && (access.kind !== 'vendor' || access.job.awardedVendorId !== access.actor.id)) {
    throw forbidden('Only the shop this job was awarded to can do this.');
  }
  const now = deps.now();
  deps.db.transaction((tx) => {
    const job = tx.select().from(jobs).where(eq(jobs.id, access.job.id)).get();
    if (job === undefined) throw notFound('Job not found.');
    if (!rule.from.includes(job.status)) {
      throw conflict('bad_transition', `A job that is ${job.status.replace('_', ' ')} cannot become ${status.replace('_', ' ')}.`);
    }
    tx.update(jobs).set({ status, updatedAt: now }).where(eq(jobs.id, job.id)).run();
    touchLinks(tx, job.id, now);
  });
  deps.hub.publish([access.job.clientId, ...linkedVendorIds(deps.db, access.job.id)], { kind: 'job', jobId: access.job.id });
}

// ── Reading ──────────────────────────────────────────────────────────────────

export interface QuoteView {
  id: string;
  vendorId: string;
  price: string;
  currency: string;
  leadTimeDays: number;
  validUntil: string | null;
  notes: string;
  status: QuoteStatus;
  createdAt: string;
}

/** Quotes on a job within the caller's scope: a vendor gets only its own. */
function quotesFor(db: DbOrTx, access: JobAccess): QuoteView[] {
  const scope = vendorScope(access);
  const rows = db
    .select()
    .from(quotes)
    .where(scope === 'all' ? eq(quotes.jobId, access.job.id) : and(eq(quotes.jobId, access.job.id), eq(quotes.vendorId, scope.only)))
    .orderBy(desc(quotes.createdAt))
    .all();
  return rows.map((q) => ({
    id: q.id,
    vendorId: q.vendorId,
    price: minorToPrice(q.priceMinor),
    currency: q.currency,
    leadTimeDays: q.leadTimeDays,
    validUntil: q.validUntil,
    notes: q.notes,
    status: q.status,
    createdAt: iso(q.createdAt),
  }));
}

/** Unread messages for `readerId` on a job, per thread. For a vendor, only its own thread counts. */
function unreadByThread(db: DbOrTx, jobId: string, reader: { id: string; role: Role }): Map<string, number> {
  const rows = db
    .select({ vendorId: messages.vendorId, n: sql<number>`count(*)` })
    .from(messages)
    .where(
      and(
        eq(messages.jobId, jobId),
        ne(messages.senderId, reader.id),
        isNull(messages.readAt),
        unreadScope(reader),
      ),
    )
    .groupBy(messages.vendorId)
    .all();
  return new Map(rows.map((r) => [r.vendorId, Number(r.n)]));
}

interface JobCore {
  id: string;
  title: string;
  material: string;
  quantity: number;
  neededBy: string | null;
  notes: string;
  status: JobStatus;
  createdAt: string;
  updatedAt: string;
}

function core(job: JobRow): JobCore {
  return {
    id: job.id,
    title: job.title,
    material: job.material,
    quantity: job.quantity,
    neededBy: job.neededBy,
    notes: job.notes,
    status: job.status,
    createdAt: iso(job.createdAt),
    updatedAt: iso(job.updatedAt),
  };
}

export interface JobVendorView {
  id: string;
  fullName: string;
  company: string;
  city: string;
  status: JobVendorStatus;
  invitedAt: string;
  unread: number;
}

export type JobView =
  | {
      access: 'client' | 'admin';
      job: JobCore & { awardedVendorId: string | null; postedByRoshera: boolean };
      client: { id: string; fullName: string; company: string };
      files: FileView[];
      vendors: JobVendorView[];
      quotes: QuoteView[];
      actions: JobAction[];
    }
  | {
      access: 'vendor';
      job: JobCore & { awardedToMe: boolean };
      client: { fullName: string; company: string };
      files: FileView[];
      myStatus: JobVendorStatus;
      quotes: QuoteView[];
      unread: number;
      actions: JobAction[];
    };

function clientOf(db: DbOrTx, clientId: string): { id: string; fullName: string; company: string } {
  const p = db.select().from(profiles).where(eq(profiles.id, clientId)).get();
  if (p === undefined) throw notFound('Job not found.');
  return { id: p.id, fullName: p.fullName, company: p.company };
}

/**
 * The job page, shaped for who is looking. A vendor's view is built only from its own link,
 * quotes and thread: other vendors and the awarded vendor's identity are never in it.
 */
export function jobView(deps: Deps, access: JobAccess): JobView {
  const db = deps.db;
  const { job } = access;
  const quoteViews = quotesFor(db, access);

  if (access.kind === 'vendor') {
    let link = access.link;
    if (link.status === 'invited') {
      // Opening a request is not activity on it: the shop's rail order stays as it was.
      db.update(jobVendors)
        .set({ status: 'viewed' })
        .where(and(eq(jobVendors.jobId, job.id), eq(jobVendors.vendorId, access.actor.id), eq(jobVendors.status, 'invited')))
        .run();
      link = { ...link, status: 'viewed' };
      deps.hub.publish([job.clientId], { kind: 'job', jobId: job.id });
    }
    const client = clientOf(db, job.clientId);
    const vendorAccess: VendorJobAccess = { ...access, link };
    return {
      access: 'vendor',
      job: {
        ...core(job),
        updatedAt: iso(vendorActivity(db, access.actor.id, [job.id]).get(job.id) ?? link.updatedAt),
        awardedToMe: job.awardedVendorId === access.actor.id,
      },
      client: { fullName: client.fullName, company: client.company },
      files: filesOf(db, job.id),
      myStatus: link.status,
      quotes: quoteViews,
      unread: unreadByThread(db, job.id, access.actor).get(access.actor.id) ?? 0,
      actions: allowedActions(vendorAccess, { hasSubmittedQuote: quoteViews.some((q) => q.status === 'submitted') }),
    };
  }

  // The owning client and admins. Unread counts are the client's (admins do not take part).
  const unread = unreadByThread(db, job.id, { id: job.clientId, role: 'client' });
  const vendorRows = db
    .select({ link: jobVendors, profile: profiles, city: vendors.city })
    .from(jobVendors)
    .innerJoin(profiles, eq(profiles.id, jobVendors.vendorId))
    .leftJoin(vendors, eq(vendors.profileId, jobVendors.vendorId))
    .where(eq(jobVendors.jobId, job.id))
    .orderBy(jobVendors.invitedAt)
    .all();
  return {
    access: access.kind,
    job: { ...core(job), awardedVendorId: job.awardedVendorId, postedByRoshera: postedByRoshera(job) },
    client: clientOf(db, job.clientId),
    files: filesOf(db, job.id),
    vendors: vendorRows.map((r) => ({
      id: r.profile.id,
      fullName: r.profile.fullName,
      company: r.profile.company,
      city: r.city ?? '',
      status: r.link.status,
      invitedAt: iso(r.link.invitedAt),
      unread: access.kind === 'client' ? (unread.get(r.profile.id) ?? 0) : 0,
    })),
    quotes: quoteViews,
    actions: allowedActions(access, { hasSubmittedQuote: false }),
  };
}

// ── Activity ─────────────────────────────────────────────────────────────────

function latest(into: Map<string, number>, rows: Array<{ jobId: string; at: number | null }>): void {
  for (const { jobId, at } of rows) {
    if (at === null) continue;
    const seen = into.get(jobId);
    if (seen === undefined || at > seen) into.set(jobId, at);
  }
}

/**
 * When each of a shop's jobs last changed in a way that shop can see: its own link (sent, status,
 * job-wide changes), its own quotes and its own thread. Built only from the shop's own rows, so
 * another shop quoting or writing on the same job never moves it.
 */
export function vendorActivity(db: DbOrTx, vendorId: string, jobIds?: string[]): Map<string, number> {
  const onJobs = <T extends SQL | undefined>(cond: T, column: typeof jobVendors.jobId | typeof messages.jobId | typeof quotes.jobId) =>
    jobIds === undefined ? cond : and(cond, inArray(column, jobIds));
  const out = new Map<string, number>();
  latest(
    out,
    db
      .select({ jobId: jobVendors.jobId, at: jobVendors.updatedAt })
      .from(jobVendors)
      .where(onJobs(eq(jobVendors.vendorId, vendorId), jobVendors.jobId))
      .all(),
  );
  latest(
    out,
    db
      .select({ jobId: messages.jobId, at: max(messages.createdAt) })
      .from(messages)
      .where(onJobs(eq(messages.vendorId, vendorId), messages.jobId))
      .groupBy(messages.jobId)
      .all(),
  );
  latest(
    out,
    db
      .select({ jobId: quotes.jobId, at: max(quotes.updatedAt) })
      .from(quotes)
      .where(onJobs(eq(quotes.vendorId, vendorId), quotes.jobId))
      .groupBy(quotes.jobId)
      .all(),
  );
  return out;
}

/** When each job last changed for its owner (and admins): the job itself, any shop's status, any message. */
function ownerActivity(db: DbOrTx, jobRows: JobRow[]): Map<string, number> {
  const out = new Map<string, number>();
  if (jobRows.length === 0) return out;
  const ids = jobRows.map((j) => j.id);
  latest(out, jobRows.map((j) => ({ jobId: j.id, at: j.updatedAt })));
  latest(
    out,
    db
      .select({ jobId: jobVendors.jobId, at: max(jobVendors.updatedAt) })
      .from(jobVendors)
      .where(inArray(jobVendors.jobId, ids))
      .groupBy(jobVendors.jobId)
      .all(),
  );
  latest(
    out,
    db
      .select({ jobId: messages.jobId, at: max(messages.createdAt) })
      .from(messages)
      .where(inArray(messages.jobId, ids))
      .groupBy(messages.jobId)
      .all(),
  );
  return out;
}

// ── The workspace list ───────────────────────────────────────────────────────

export type JobListItem =
  | {
      access: 'client' | 'admin';
      id: string;
      title: string;
      material: string;
      quantity: number;
      status: JobStatus;
      neededBy: string | null;
      createdAt: string;
      /** Same as lastActivityAt; kept for clients of the v1 list. */
      updatedAt: string;
      lastActivityAt: string;
      clientCompany: string;
      /** An admin created it in the client's name. */
      postedByRoshera: boolean;
      vendorCount: number;
      quoteCount: number;
      unread: number;
    }
  | {
      access: 'vendor';
      id: string;
      title: string;
      material: string;
      quantity: number;
      status: JobStatus;
      neededBy: string | null;
      /** When the job was sent to this shop. */
      createdAt: string;
      updatedAt: string;
      lastActivityAt: string;
      clientCompany: string;
      myStatus: JobVendorStatus;
      unread: number;
    };

const byActivity = (a: { lastActivityAt: string }, b: { lastActivityAt: string }): number =>
  a.lastActivityAt < b.lastActivityAt ? 1 : a.lastActivityAt > b.lastActivityAt ? -1 : 0;

/** The workspace rail: a client's own jobs, a vendor's received jobs, or every job for an admin; latest activity first. */
export function listJobs(deps: Deps, actor: Actor): JobListItem[] {
  const db = deps.db;
  if (actor.role === 'vendor') {
    const rows = db
      .select({ job: jobs, link: jobVendors, clientCompany: profiles.company })
      .from(jobVendors)
      .innerJoin(jobs, eq(jobs.id, jobVendors.jobId))
      .innerJoin(profiles, eq(profiles.id, jobs.clientId))
      .where(eq(jobVendors.vendorId, actor.id))
      .all();
    const unread = new Map(
      db
        .select({ jobId: messages.jobId, n: sql<number>`count(*)` })
        .from(messages)
        .where(and(unreadScope(actor), ne(messages.senderId, actor.id), isNull(messages.readAt)))
        .groupBy(messages.jobId)
        .all()
        .map((r) => [r.jobId, Number(r.n)]),
    );
    const activity = vendorActivity(db, actor.id);
    return rows
      .map((r) => {
        const at = iso(activity.get(r.job.id) ?? r.link.updatedAt);
        return {
          access: 'vendor' as const,
          id: r.job.id,
          title: r.job.title,
          material: r.job.material,
          quantity: r.job.quantity,
          status: r.job.status,
          neededBy: r.job.neededBy,
          createdAt: iso(r.link.invitedAt),
          updatedAt: at,
          lastActivityAt: at,
          clientCompany: r.clientCompany,
          myStatus: r.link.status,
          unread: unread.get(r.job.id) ?? 0,
        };
      })
      .sort(byActivity);
  }

  const isAdmin = actor.role === 'admin';
  const rows = db
    .select({ job: jobs, clientCompany: profiles.company })
    .from(jobs)
    .innerJoin(profiles, eq(profiles.id, jobs.clientId))
    .where(isAdmin ? undefined : eq(jobs.clientId, actor.id))
    .all();
  const ids = rows.map((r) => r.job.id);
  if (ids.length === 0) return [];
  const vendorCounts = new Map(
    db
      .select({ jobId: jobVendors.jobId, n: sql<number>`count(*)` })
      .from(jobVendors)
      .where(inArray(jobVendors.jobId, ids))
      .groupBy(jobVendors.jobId)
      .all()
      .map((r) => [r.jobId, Number(r.n)]),
  );
  const quoteCounts = new Map(
    db
      .select({ jobId: quotes.jobId, n: sql<number>`count(*)` })
      .from(quotes)
      .where(and(inArray(quotes.jobId, ids), inArray(quotes.status, ['submitted', 'accepted'])))
      .groupBy(quotes.jobId)
      .all()
      .map((r) => [r.jobId, Number(r.n)]),
  );
  const unread = isAdmin
    ? new Map<string, number>()
    : new Map(
        db
          .select({ jobId: messages.jobId, n: sql<number>`count(*)` })
          .from(messages)
          .where(and(inArray(messages.jobId, ids), ne(messages.senderId, actor.id), isNull(messages.readAt)))
          .groupBy(messages.jobId)
          .all()
          .map((r) => [r.jobId, Number(r.n)]),
      );
  const activity = ownerActivity(
    db,
    rows.map((r) => r.job),
  );
  return rows
    .map((r) => {
      const at = iso(activity.get(r.job.id) ?? r.job.updatedAt);
      return {
        access: isAdmin ? ('admin' as const) : ('client' as const),
        id: r.job.id,
        title: r.job.title,
        material: r.job.material,
        quantity: r.job.quantity,
        status: r.job.status,
        neededBy: r.job.neededBy,
        createdAt: iso(r.job.createdAt),
        updatedAt: at,
        lastActivityAt: at,
        clientCompany: r.clientCompany,
        postedByRoshera: postedByRoshera(r.job),
        vendorCount: vendorCounts.get(r.job.id) ?? 0,
        quoteCount: quoteCounts.get(r.job.id) ?? 0,
        unread: unread.get(r.job.id) ?? 0,
      };
    })
    .sort(byActivity);
}
