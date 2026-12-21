import { desc, eq, gte, inArray, isNotNull, min, ne, sql } from 'drizzle-orm';
import type { Deps } from '../context.js';
import { jobs, jobVendors, profiles, quotes, users, JOB_STATUSES, type JobStatus } from '../db/schema.js';

// The experiment's numbers, for the admin's home: who is on the portal, where the jobs stand, and
// how fast shops answer. Every figure is counted from the rows as they are; nothing is estimated.

const DAY = 24 * 60 * 60 * 1000;
const HOUR = 60 * 60 * 1000;
const ACTIVITY_LIMIT = 25;

export interface PeopleCount {
  /** Approved and has set a password. */
  joined: number;
  /** Added by an admin, approved, no password yet. */
  invited: number;
  /** Signed up and waiting for approval. */
  waiting: number;
}

export type ActivityItem =
  | { kind: 'signup' | 'invited' | 'joined'; at: string; accountId: string; role: 'client' | 'vendor'; company: string }
  | { kind: 'job_posted'; at: string; jobId: string; title: string; clientCompany: string; byRoshera: boolean }
  | { kind: 'job_sent'; at: string; jobId: string; title: string; clientCompany: string; shops: number }
  | { kind: 'quote'; at: string; jobId: string; title: string; vendorId: string; vendorCompany: string }
  | { kind: 'award'; at: string; jobId: string; title: string; vendorId: string; vendorCompany: string };

export interface AdminOverview {
  shops: PeopleCount;
  clients: PeopleCount;
  jobs: {
    total: number;
    byStatus: Record<JobStatus, number>;
    /** Jobs sent to at least one shop. */
    sent: number;
    /** Jobs with an accepted quote (whatever happened after). */
    awarded: number;
  };
  /** Quotes sent in the last 7 days, one per shop per job: a revision is not counted again. */
  quotesLast7Days: number;
  /** Median hours from a job first going to shops to its first quote, over jobs that have one. */
  medianHoursToFirstQuote: number | null;
  /** How many jobs that median is taken over. */
  jobsWithAQuote: number;
  activity: ActivityItem[];
  signupLinks: { vendor: string; client: string };
}

const iso = (ms: number): string => new Date(ms).toISOString();

export function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  const m = sorted.length % 2 === 1 ? (sorted[mid] ?? 0) : ((sorted[mid - 1] ?? 0) + (sorted[mid] ?? 0)) / 2;
  return Math.round(m * 10) / 10;
}

function people(deps: Deps, role: 'client' | 'vendor'): PeopleCount {
  const rows = deps.db
    .select({ status: profiles.status, hasPassword: sql<number>`${users.passwordHash} <> ''`, n: sql<number>`count(*)` })
    .from(profiles)
    .innerJoin(users, eq(users.id, profiles.id))
    .where(eq(profiles.role, role))
    .groupBy(profiles.status, sql`${users.passwordHash} <> ''`)
    .all();
  const out: PeopleCount = { joined: 0, invited: 0, waiting: 0 };
  for (const r of rows) {
    const n = Number(r.n);
    if (r.status === 'pending') out.waiting += n;
    else if (r.status === 'approved') {
      if (Number(r.hasPassword) === 1) out.joined += n;
      else out.invited += n;
    }
  }
  return out;
}

export function adminOverview(deps: Deps): AdminOverview {
  const db = deps.db;
  const now = deps.now();

  const byStatus = Object.fromEntries(JOB_STATUSES.map((s) => [s, 0])) as Record<JobStatus, number>;
  for (const r of db.select({ status: jobs.status, n: sql<number>`count(*)` }).from(jobs).groupBy(jobs.status).all()) {
    byStatus[r.status] = Number(r.n);
  }
  const total = Object.values(byStatus).reduce((a, b) => a + b, 0);
  const awarded = Number(db.select({ n: sql<number>`count(*)` }).from(jobs).where(isNotNull(jobs.awardedVendorId)).get()?.n ?? 0);

  // When each job first went to shops, and when its first quote came (a later-withdrawn one counts:
  // the shop did answer then).
  const firstSent = new Map(
    db
      .select({ jobId: jobVendors.jobId, at: min(jobVendors.invitedAt) })
      .from(jobVendors)
      .groupBy(jobVendors.jobId)
      .all()
      .map((r) => [r.jobId, r.at]),
  );
  const firstQuote = db.select({ jobId: quotes.jobId, at: min(quotes.createdAt) }).from(quotes).groupBy(quotes.jobId).all();
  const waits: number[] = [];
  for (const q of firstQuote) {
    const sent = firstSent.get(q.jobId);
    if (sent === undefined || sent === null || q.at === null) continue;
    waits.push(Math.max(0, q.at - sent) / HOUR);
  }

  const quotesLast7Days = Number(
    db
      .select({ n: sql<number>`count(distinct ${quotes.jobId} || ':' || ${quotes.vendorId})` })
      .from(quotes)
      .where(gte(quotes.createdAt, now - 7 * DAY))
      .get()?.n ?? 0,
  );

  return {
    shops: people(deps, 'vendor'),
    clients: people(deps, 'client'),
    jobs: { total, byStatus, sent: firstSent.size, awarded },
    quotesLast7Days,
    medianHoursToFirstQuote: median(waits),
    jobsWithAQuote: waits.length,
    activity: recentActivity(deps),
    signupLinks: {
      vendor: new URL('/signup?as=vendor', deps.config.portalUrl).toString(),
      client: new URL('/signup?as=client', deps.config.portalUrl).toString(),
    },
  };
}

/** The latest things that happened on the portal, newest first. */
function recentActivity(deps: Deps): ActivityItem[] {
  const db = deps.db;
  const items: Array<ActivityItem & { ms: number }> = [];

  const accounts = db
    .select({ profile: profiles, verifiedAt: users.emailVerifiedAt, passwordHash: users.passwordHash })
    .from(profiles)
    .innerJoin(users, eq(users.id, profiles.id))
    .where(ne(profiles.role, 'admin'))
    .orderBy(desc(profiles.createdAt))
    .limit(ACTIVITY_LIMIT)
    .all();
  for (const a of accounts) {
    const role = a.profile.role === 'vendor' ? 'vendor' : 'client';
    const base = { accountId: a.profile.id, role, company: a.profile.company } as const;
    items.push({ kind: a.profile.invitedBy === null ? 'signup' : 'invited', at: iso(a.profile.createdAt), ms: a.profile.createdAt, ...base });
    // An invited person confirms their email by setting their password: that is when they joined.
    if (a.profile.invitedBy !== null && a.passwordHash !== '' && a.verifiedAt !== null) {
      items.push({ kind: 'joined', at: iso(a.verifiedAt), ms: a.verifiedAt, ...base });
    }
  }

  const posted = db
    .select({ job: jobs, clientCompany: profiles.company })
    .from(jobs)
    .innerJoin(profiles, eq(profiles.id, jobs.clientId))
    .orderBy(desc(jobs.createdAt))
    .limit(ACTIVITY_LIMIT)
    .all();
  for (const p of posted) {
    items.push({
      kind: 'job_posted',
      at: iso(p.job.createdAt),
      ms: p.job.createdAt,
      jobId: p.job.id,
      title: p.job.title,
      clientCompany: p.clientCompany,
      byRoshera: p.job.createdBy !== null && p.job.createdBy !== p.job.clientId,
    });
  }

  // One "sent" line per sending: the shops a job went to at the same moment.
  const sends = db
    .select({ jobId: jobVendors.jobId, at: jobVendors.invitedAt, shops: sql<number>`count(*)` })
    .from(jobVendors)
    .groupBy(jobVendors.jobId, jobVendors.invitedAt)
    .orderBy(desc(jobVendors.invitedAt))
    .limit(ACTIVITY_LIMIT)
    .all();
  const quoteRows = db
    .select({ quote: quotes })
    .from(quotes)
    .orderBy(desc(quotes.createdAt))
    .limit(ACTIVITY_LIMIT)
    .all()
    .map((r) => r.quote);
  const awards = db
    .select({ quote: quotes })
    .from(quotes)
    .where(eq(quotes.status, 'accepted'))
    .orderBy(desc(quotes.updatedAt))
    .limit(ACTIVITY_LIMIT)
    .all()
    .map((r) => r.quote);

  const jobIds = [...new Set([...sends.map((s) => s.jobId), ...quoteRows.map((q) => q.jobId), ...awards.map((q) => q.jobId)])];
  const vendorIds = [...new Set([...quoteRows.map((q) => q.vendorId), ...awards.map((q) => q.vendorId)])];
  const jobInfo = new Map(
    jobIds.length === 0
      ? []
      : db
          .select({ id: jobs.id, title: jobs.title, clientCompany: profiles.company })
          .from(jobs)
          .innerJoin(profiles, eq(profiles.id, jobs.clientId))
          .where(inArray(jobs.id, jobIds))
          .all()
          .map((j) => [j.id, j]),
  );
  const vendorCompany = new Map(
    vendorIds.length === 0
      ? []
      : db
          .select({ id: profiles.id, company: profiles.company })
          .from(profiles)
          .where(inArray(profiles.id, vendorIds))
          .all()
          .map((v) => [v.id, v.company]),
  );

  for (const s of sends) {
    const j = jobInfo.get(s.jobId);
    if (j === undefined) continue;
    items.push({ kind: 'job_sent', at: iso(s.at), ms: s.at, jobId: s.jobId, title: j.title, clientCompany: j.clientCompany, shops: Number(s.shops) });
  }
  for (const q of quoteRows) {
    const j = jobInfo.get(q.jobId);
    if (j === undefined) continue;
    items.push({ kind: 'quote', at: iso(q.createdAt), ms: q.createdAt, jobId: q.jobId, title: j.title, vendorId: q.vendorId, vendorCompany: vendorCompany.get(q.vendorId) ?? 'A shop' });
  }
  for (const q of awards) {
    const j = jobInfo.get(q.jobId);
    if (j === undefined) continue;
    items.push({ kind: 'award', at: iso(q.updatedAt), ms: q.updatedAt, jobId: q.jobId, title: j.title, vendorId: q.vendorId, vendorCompany: vendorCompany.get(q.vendorId) ?? 'A shop' });
  }

  // Newest first; at the same moment, the later step of the flow (an award after its quote) first.
  const order: Record<ActivityItem['kind'], number> = { award: 6, quote: 5, job_sent: 4, job_posted: 3, joined: 2, invited: 1, signup: 1 };
  return items
    .sort((a, b) => b.ms - a.ms || order[b.kind] - order[a.kind])
    .slice(0, ACTIVITY_LIMIT)
    .map(({ ms: _ms, ...item }) => item as ActivityItem);
}
