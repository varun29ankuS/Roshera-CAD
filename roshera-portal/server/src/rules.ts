// What may happen to a job next, and who may make it happen. The services enforce these; the job
// views send the same answers to the browser as `actions`, so buttons appear only when they work.

import { postedByRoshera, type JobAccess } from './authz.js';
import type { JobStatus, JobVendorStatus } from './db/schema.js';

export type JobAction =
  | 'edit'
  | 'upload'
  | 'delete_file'
  | 'send'
  | 'accept_quote'
  | 'cancel'
  | 'close'
  | 'quote'
  | 'decline'
  | 'withdraw_quote'
  | 'start_production'
  | 'mark_delivered'
  | 'message';

/** Status changes made through POST /jobs/:id/status, with the party allowed to make each. */
export const STATUS_CHANGES: Record<
  'in_production' | 'delivered' | 'closed' | 'cancelled',
  { from: readonly JobStatus[]; by: 'client' | 'awarded_vendor' }
> = {
  // The shop that won the job reports progress...
  in_production: { from: ['awarded'], by: 'awarded_vendor' },
  delivered: { from: ['in_production'], by: 'awarded_vendor' },
  // ...and the client closes it once the parts are received, or calls it off before production.
  closed: { from: ['delivered'], by: 'client' },
  cancelled: { from: ['draft', 'open', 'awarded'], by: 'client' },
};

const VENDOR_CAN_QUOTE: readonly JobVendorStatus[] = ['invited', 'viewed', 'quoted', 'declined'];
const VENDOR_CAN_DECLINE: readonly JobVendorStatus[] = ['invited', 'viewed', 'quoted'];

export function vendorCanQuote(jobStatus: JobStatus, link: JobVendorStatus): boolean {
  return jobStatus === 'open' && VENDOR_CAN_QUOTE.includes(link);
}

export function vendorCanDecline(jobStatus: JobStatus, link: JobVendorStatus): boolean {
  return jobStatus === 'open' && VENDOR_CAN_DECLINE.includes(link);
}

export function clientCanEdit(status: JobStatus): boolean {
  return status === 'draft' || status === 'open';
}

export function allowedActions(access: JobAccess, opts: { hasSubmittedQuote: boolean }): JobAction[] {
  const status = access.job.status;
  const out: JobAction[] = [];
  switch (access.kind) {
    case 'admin':
      // Only on a job Roshera posted for a client: shape it and send it, as its poster.
      if (postedByRoshera(access.job)) {
        if (clientCanEdit(status)) out.push('edit', 'upload', 'send');
        if (status === 'draft') out.push('delete_file');
      }
      return out;
    case 'client':
      if (clientCanEdit(status)) out.push('edit', 'upload', 'send');
      if (status === 'draft') out.push('delete_file');
      if (status === 'open') out.push('accept_quote');
      if (STATUS_CHANGES.cancelled.from.includes(status)) out.push('cancel');
      if (STATUS_CHANGES.closed.from.includes(status)) out.push('close');
      if (status !== 'draft') out.push('message');
      return out;
    case 'vendor': {
      const link = access.link.status;
      if (vendorCanQuote(status, link)) out.push('quote');
      if (vendorCanDecline(status, link)) out.push('decline');
      if (status === 'open' && opts.hasSubmittedQuote) out.push('withdraw_quote');
      const awardedToMe = access.job.awardedVendorId === access.actor.id;
      if (awardedToMe && STATUS_CHANGES.in_production.from.includes(status)) out.push('start_production');
      if (awardedToMe && STATUS_CHANGES.delivered.from.includes(status)) out.push('mark_delivered');
      out.push('message');
      return out;
    }
  }
}
