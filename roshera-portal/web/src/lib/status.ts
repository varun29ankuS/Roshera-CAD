// How statuses read on screen, and the small decisions built on them (grouping, the quote
// comparison). Pure functions: tested in test/status.test.ts.

import type { JobStatus, JobVendorStatus, QuoteStatus, QuoteView, VendorJobListItem } from '../types';

export type Tone = 'neutral' | 'blue' | 'ok' | 'amber' | 'bad';

export const JOB_STATUS: Record<JobStatus, { label: string; tone: Tone }> = {
  draft: { label: 'Draft', tone: 'neutral' },
  open: { label: 'Open for quotes', tone: 'blue' },
  awarded: { label: 'Awarded', tone: 'ok' },
  in_production: { label: 'In production', tone: 'amber' },
  delivered: { label: 'Delivered', tone: 'ok' },
  closed: { label: 'Closed', tone: 'neutral' },
  cancelled: { label: 'Cancelled', tone: 'bad' },
};

export const VENDOR_STATUS: Record<JobVendorStatus, { label: string; tone: Tone }> = {
  invited: { label: 'Sent', tone: 'neutral' },
  viewed: { label: 'Viewed', tone: 'blue' },
  quoted: { label: 'Quoted', tone: 'blue' },
  declined: { label: 'Declined', tone: 'bad' },
  awarded: { label: 'Awarded', tone: 'ok' },
  not_selected: { label: 'Not selected', tone: 'neutral' },
};

export const QUOTE_STATUS: Record<QuoteStatus, { label: string; tone: Tone }> = {
  submitted: { label: 'Current', tone: 'blue' },
  withdrawn: { label: 'Replaced or withdrawn', tone: 'neutral' },
  accepted: { label: 'Accepted', tone: 'ok' },
  rejected: { label: 'Not accepted', tone: 'neutral' },
};

export type VendorGroup = 'new' | 'quoted' | 'awarded' | 'past';

export const VENDOR_GROUPS: Array<{ key: VendorGroup; title: string }> = [
  { key: 'new', title: 'New: waiting for your quote' },
  { key: 'quoted', title: 'Quoted' },
  { key: 'awarded', title: 'Awarded to you' },
  { key: 'past', title: 'Declined, not selected or closed' },
];

/** Where a job sits on a vendor's dashboard. */
export function vendorGroup(item: Pick<VendorJobListItem, 'status' | 'myStatus'>): VendorGroup {
  if (item.myStatus === 'awarded') return 'awarded';
  if (item.status !== 'open') return 'past';
  if (item.myStatus === 'quoted') return 'quoted';
  if (item.myStatus === 'invited' || item.myStatus === 'viewed') return 'new';
  return 'past';
}

export function groupVendorJobs<T extends Pick<VendorJobListItem, 'status' | 'myStatus'>>(items: T[]): Record<VendorGroup, T[]> {
  const out: Record<VendorGroup, T[]> = { new: [], quoted: [], awarded: [], past: [] };
  for (const item of items) out[vendorGroup(item)].push(item);
  return out;
}

/** Each shop's offer that is still in play: the newest quote that was not replaced or withdrawn. */
export function currentQuotes(quotes: QuoteView[]): QuoteView[] {
  const byVendor = new Map<string, QuoteView>();
  for (const q of quotes) {
    if (q.status === 'withdrawn') continue;
    const seen = byVendor.get(q.vendorId);
    if (seen === undefined || q.createdAt > seen.createdAt) byVendor.set(q.vendorId, q);
  }
  return [...byVendor.values()].sort((a, b) => priceMinor(a.price) - priceMinor(b.price));
}

/** "12500.50" -> 1250050, exact. */
export function priceMinor(price: string): number {
  const [whole = '0', frac = ''] = price.split('.');
  return Number(whole) * 100 + Number(frac.padEnd(2, '0').slice(0, 2));
}

/**
 * The lowest price and the shortest lead time among submitted quotes. Prices are compared only
 * when every quote is in the same currency; otherwise no lowest price is claimed.
 */
export function bestOf(quotes: QuoteView[]): { lowestPriceId: string | null; fastestId: string | null } {
  const live = quotes.filter((q) => q.status === 'submitted');
  if (live.length < 2) return { lowestPriceId: null, fastestId: null };
  const oneCurrency = live.every((q) => q.currency === live[0]?.currency);
  let lowest: QuoteView | null = null;
  let fastest: QuoteView | null = null;
  for (const q of live) {
    if (oneCurrency && (lowest === null || priceMinor(q.price) < priceMinor(lowest.price))) lowest = q;
    if (fastest === null || q.leadTimeDays < fastest.leadTimeDays) fastest = q;
  }
  const uniqueLowest = lowest !== null && live.filter((q) => priceMinor(q.price) === priceMinor(lowest.price)).length === 1;
  const uniqueFastest = fastest !== null && live.filter((q) => q.leadTimeDays === fastest.leadTimeDays).length === 1;
  return {
    lowestPriceId: uniqueLowest && lowest !== null ? lowest.id : null,
    fastestId: uniqueFastest && fastest !== null ? fastest.id : null,
  };
}

/** A quote with no expiry (null) never expires. */
export function isExpired(validUntil: string | null, today: string): boolean {
  return validUntil !== null && validUntil < today;
}

export function formatValidUntil(validUntil: string | null): string {
  return validUntil === null ? '—' : formatDate(validUntil);
}

/** The shop's own status as the shop reads it about itself. */
const SELF_STATUS: Record<JobVendorStatus, string> = {
  invited: 'new',
  viewed: 'viewed',
  quoted: 'quoted',
  declined: 'declined',
  awarded: 'awarded',
  not_selected: 'not selected',
};

/**
 * Badges for the top of a shop's job page: the job's status and the shop's own. When both say
 * the same thing ("Awarded") one badge is shown; otherwise each is labelled so they read apart.
 */
export function vendorHeaderBadges(job: JobStatus, mine: JobVendorStatus): Array<{ label: string; tone: Tone }> {
  const j = JOB_STATUS[job];
  const v = VENDOR_STATUS[mine];
  if (j.label.toLowerCase() === v.label.toLowerCase()) return [{ label: j.label, tone: j.tone }];
  return [
    { label: `Job: ${j.label.toLowerCase()}`, tone: j.tone },
    { label: `You: ${SELF_STATUS[mine]}`, tone: v.tone },
  ];
}

export function formatMoney(price: string, currency: string): string {
  const [whole = '0', frac = '00'] = price.split('.');
  const grouped =
    currency === 'INR'
      ? // Indian grouping: 12,34,567
        whole.replace(/(\d)(?=(\d\d)+\d$)/g, '$1,')
      : whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return `${currency} ${grouped}.${frac.padEnd(2, '0')}`;
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10 * 1024 ? 1 : 0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

export function formatDate(isoDate: string): string {
  const d = new Date(isoDate.length === 10 ? `${isoDate}T00:00:00Z` : isoDate);
  return d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric', timeZone: isoDate.length === 10 ? 'UTC' : undefined });
}

export function formatDateTime(iso: string): string {
  return new Date(iso).toLocaleString('en-GB', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
}

/** Index of the first message the reader has not read yet (written by the other side), or -1. */
export function firstUnreadIndex(messages: Array<{ mine: boolean; readAt: string | null }>): number {
  return messages.findIndex((m) => !m.mine && m.readAt === null);
}
