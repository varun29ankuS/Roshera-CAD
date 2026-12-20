import { randomUUID } from 'node:crypto';
import { and, eq, inArray, ne } from 'drizzle-orm';
import type { ClientJobAccess, VendorJobAccess } from '../authz.js';
import type { Deps } from '../context.js';
import { jobs, jobVendors, quotes, users } from '../db/schema.js';
import { badRequest, conflict, notFound } from '../lib/errors.js';
import { mails } from '../mail/templates.js';
import { vendorCanDecline, vendorCanQuote } from '../rules.js';
import { priceToMinor } from '../validation.js';
import { jobLink, jobParticipants, today } from './jobs.js';

export interface QuoteInput {
  price: string;
  currency: string;
  leadTimeDays: number;
  validUntil: string | null;
  notes: string;
}

/**
 * Submit a quote, or revise one: the vendor's previous submitted quote is withdrawn and the new
 * one takes its place, so the client always compares each shop's latest offer.
 */
export function submitQuote(deps: Deps, access: VendorJobAccess, input: QuoteInput): { id: string } {
  if (input.validUntil !== null && input.validUntil < today(deps)) {
    throw badRequest('invalid_input', 'The quote must be valid until today or later.');
  }
  const now = deps.now();
  const id = randomUUID();
  const vendorId = access.actor.id;
  deps.db.transaction((tx) => {
    const job = tx.select().from(jobs).where(eq(jobs.id, access.job.id)).get();
    const link = tx
      .select()
      .from(jobVendors)
      .where(and(eq(jobVendors.jobId, access.job.id), eq(jobVendors.vendorId, vendorId)))
      .get();
    if (job === undefined || link === undefined) throw notFound('Job not found.');
    if (!vendorCanQuote(job.status, link.status)) {
      throw conflict('quoting_closed', 'This job is no longer taking quotes.');
    }
    tx.update(quotes)
      .set({ status: 'withdrawn', updatedAt: now })
      .where(and(eq(quotes.jobId, job.id), eq(quotes.vendorId, vendorId), eq(quotes.status, 'submitted')))
      .run();
    tx.insert(quotes)
      .values({
        id,
        jobId: job.id,
        vendorId,
        priceMinor: priceToMinor(input.price),
        currency: input.currency,
        leadTimeDays: input.leadTimeDays,
        validUntil: input.validUntil,
        notes: input.notes,
        status: 'submitted',
        createdAt: now,
        updatedAt: now,
      })
      .run();
    tx.update(jobVendors)
      .set({ status: 'quoted', updatedAt: now })
      .where(and(eq(jobVendors.jobId, job.id), eq(jobVendors.vendorId, vendorId)))
      .run();
    tx.update(jobs).set({ updatedAt: now }).where(eq(jobs.id, job.id)).run();
  });
  const clientEmail = deps.db.select({ email: users.email }).from(users).where(eq(users.id, access.job.clientId)).get();
  if (clientEmail !== undefined) {
    deps.mailer.send(mails.newQuote(clientEmail.email, access.job.title, jobLink(deps, access.job.id)));
  }
  deps.hub.publish(jobParticipants(deps.db, access.job), { kind: 'quote', jobId: access.job.id, vendorId });
  return { id };
}

/** Take back the current quote while the job is still open. */
export function withdrawQuote(deps: Deps, access: VendorJobAccess, quoteId: string): void {
  const now = deps.now();
  deps.db.transaction((tx) => {
    const quote = tx
      .select()
      .from(quotes)
      .where(and(eq(quotes.id, quoteId), eq(quotes.jobId, access.job.id), eq(quotes.vendorId, access.actor.id)))
      .get();
    if (quote === undefined) throw notFound('Quote not found.');
    const job = tx.select({ status: jobs.status }).from(jobs).where(eq(jobs.id, access.job.id)).get();
    if (job?.status !== 'open' || quote.status !== 'submitted') {
      throw conflict('quote_locked', 'Only a submitted quote on an open job can be withdrawn.');
    }
    tx.update(quotes).set({ status: 'withdrawn', updatedAt: now }).where(eq(quotes.id, quoteId)).run();
    tx.update(jobVendors)
      .set({ status: 'viewed', updatedAt: now })
      .where(and(eq(jobVendors.jobId, access.job.id), eq(jobVendors.vendorId, access.actor.id)))
      .run();
  });
  deps.hub.publish(jobParticipants(deps.db, access.job), { kind: 'quote', jobId: access.job.id, vendorId: access.actor.id });
}

/** The shop says no. Any submitted quote of its own is withdrawn with it. */
export function declineJob(deps: Deps, access: VendorJobAccess): void {
  const now = deps.now();
  deps.db.transaction((tx) => {
    const job = tx.select({ status: jobs.status }).from(jobs).where(eq(jobs.id, access.job.id)).get();
    const link = tx
      .select()
      .from(jobVendors)
      .where(and(eq(jobVendors.jobId, access.job.id), eq(jobVendors.vendorId, access.actor.id)))
      .get();
    if (job === undefined || link === undefined) throw notFound('Job not found.');
    if (!vendorCanDecline(job.status, link.status)) throw conflict('decline_closed', 'This job can no longer be declined.');
    tx.update(quotes)
      .set({ status: 'withdrawn', updatedAt: now })
      .where(and(eq(quotes.jobId, access.job.id), eq(quotes.vendorId, access.actor.id), eq(quotes.status, 'submitted')))
      .run();
    tx.update(jobVendors)
      .set({ status: 'declined', updatedAt: now })
      .where(and(eq(jobVendors.jobId, access.job.id), eq(jobVendors.vendorId, access.actor.id)))
      .run();
  });
  deps.hub.publish(jobParticipants(deps.db, access.job), { kind: 'quote', jobId: access.job.id, vendorId: access.actor.id });
}

/**
 * Award the job: the chosen quote is accepted, every other submitted quote is rejected, the
 * winning shop becomes `awarded` and every other shop still in the running `not_selected`.
 * One transaction, so a job is never half-awarded.
 */
export function acceptQuote(deps: Deps, access: ClientJobAccess, quoteId: string): void {
  const now = deps.now();
  const day = today(deps);
  const { winner, losers } = deps.db.transaction((tx) => {
    const job = tx.select().from(jobs).where(eq(jobs.id, access.job.id)).get();
    const quote = tx
      .select()
      .from(quotes)
      .where(and(eq(quotes.id, quoteId), eq(quotes.jobId, access.job.id)))
      .get();
    if (job === undefined || quote === undefined) throw notFound('Quote not found.');
    if (job.status !== 'open') throw conflict('job_not_open', 'This job has already been awarded or closed.');
    if (quote.status !== 'submitted') throw conflict('quote_not_current', 'This quote was revised or withdrawn.');
    if (quote.validUntil !== null && quote.validUntil < day) throw conflict('quote_expired', 'This quote has expired. Ask the shop to revise it.');

    tx.update(quotes).set({ status: 'accepted', updatedAt: now }).where(eq(quotes.id, quote.id)).run();
    tx.update(quotes)
      .set({ status: 'rejected', updatedAt: now })
      .where(and(eq(quotes.jobId, job.id), eq(quotes.status, 'submitted'), ne(quotes.id, quote.id)))
      .run();
    tx.update(jobVendors)
      .set({ status: 'awarded', updatedAt: now })
      .where(and(eq(jobVendors.jobId, job.id), eq(jobVendors.vendorId, quote.vendorId)))
      .run();
    const others = tx
      .select({ vendorId: jobVendors.vendorId })
      .from(jobVendors)
      .where(
        and(
          eq(jobVendors.jobId, job.id),
          ne(jobVendors.vendorId, quote.vendorId),
          inArray(jobVendors.status, ['invited', 'viewed', 'quoted']),
        ),
      )
      .all()
      .map((r) => r.vendorId);
    if (others.length > 0) {
      tx.update(jobVendors)
        .set({ status: 'not_selected', updatedAt: now })
        .where(and(eq(jobVendors.jobId, job.id), inArray(jobVendors.vendorId, others)))
        .run();
    }
    tx.update(jobs)
      .set({ status: 'awarded', awardedVendorId: quote.vendorId, updatedAt: now })
      .where(eq(jobs.id, job.id))
      .run();
    return { winner: quote.vendorId, losers: others };
  });

  const link = jobLink(deps, access.job.id);
  const emails = new Map(
    deps.db
      .select({ id: users.id, email: users.email })
      .from(users)
      .where(inArray(users.id, [winner, ...losers]))
      .all()
      .map((r) => [r.id, r.email]),
  );
  const winnerEmail = emails.get(winner);
  if (winnerEmail !== undefined) deps.mailer.send(mails.quoteAccepted(winnerEmail, access.job.title, link));
  for (const id of losers) {
    const email = emails.get(id);
    if (email !== undefined) deps.mailer.send(mails.notSelected(email, access.job.title, link));
  }
  deps.hub.publish([access.job.clientId, winner, ...losers], { kind: 'job', jobId: access.job.id });
}
