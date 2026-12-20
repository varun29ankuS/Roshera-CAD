import { describe, expect, it } from 'vitest';
import {
  bestOf,
  currentQuotes,
  firstUnreadIndex,
  formatBytes,
  formatMoney,
  formatValidUntil,
  groupVendorJobs,
  isExpired,
  JOB_STATUS,
  priceMinor,
  vendorGroup,
  vendorHeaderBadges,
} from '../src/lib/status';
import type { JobStatus, QuoteView } from '../src/types';

const quote = (over: Partial<QuoteView>): QuoteView => ({
  id: 'q',
  vendorId: 'v',
  price: '100.00',
  currency: 'INR',
  leadTimeDays: 10,
  validUntil: '2027-02-01',
  notes: '',
  status: 'submitted',
  createdAt: '2027-01-01T10:00:00.000Z',
  ...over,
});

describe('where a job sits on a shop dashboard', () => {
  it('new, quoted, awarded and past', () => {
    expect(vendorGroup({ status: 'open', myStatus: 'invited' })).toBe('new');
    expect(vendorGroup({ status: 'open', myStatus: 'viewed' })).toBe('new');
    expect(vendorGroup({ status: 'open', myStatus: 'quoted' })).toBe('quoted');
    expect(vendorGroup({ status: 'awarded', myStatus: 'awarded' })).toBe('awarded');
    expect(vendorGroup({ status: 'in_production', myStatus: 'awarded' })).toBe('awarded');
    expect(vendorGroup({ status: 'open', myStatus: 'declined' })).toBe('past');
    expect(vendorGroup({ status: 'awarded', myStatus: 'not_selected' })).toBe('past');
    // A job cancelled while the shop was still deciding is no longer "new".
    expect(vendorGroup({ status: 'cancelled', myStatus: 'viewed' })).toBe('past');
  });

  it('groups a list without losing any job', () => {
    const items = [
      { status: 'open' as const, myStatus: 'invited' as const },
      { status: 'open' as const, myStatus: 'quoted' as const },
      { status: 'closed' as const, myStatus: 'awarded' as const },
      { status: 'cancelled' as const, myStatus: 'quoted' as const },
    ];
    const g = groupVendorJobs(items);
    expect([g.new.length, g.quoted.length, g.awarded.length, g.past.length]).toEqual([1, 1, 1, 1]);
  });
});

describe('quote comparison', () => {
  it("keeps each shop's newest live quote, cheapest first", () => {
    const list = currentQuotes([
      quote({ id: 'a-old', vendorId: 'a', price: '900.00', status: 'withdrawn', createdAt: '2027-01-01T09:00:00Z' }),
      quote({ id: 'a-new', vendorId: 'a', price: '950.00', createdAt: '2027-01-02T09:00:00Z' }),
      quote({ id: 'b', vendorId: 'b', price: '800.00' }),
      quote({ id: 'c', vendorId: 'c', price: '1200.00', status: 'rejected' }),
    ]);
    expect(list.map((q) => q.id)).toEqual(['b', 'a-new', 'c']);
  });

  it('marks the lowest price and the fastest only when there is a clear one', () => {
    const qs = [
      quote({ id: 'a', price: '950.00', leadTimeDays: 7 }),
      quote({ id: 'b', price: '800.00', leadTimeDays: 14 }),
      quote({ id: 'c', price: '1200.00', leadTimeDays: 21 }),
    ];
    expect(bestOf(qs)).toEqual({ lowestPriceId: 'b', fastestId: 'a' });
    expect(bestOf([quote({ id: 'a', price: '1.00', leadTimeDays: 5 }), quote({ id: 'b', price: '1.00', leadTimeDays: 5 })])).toEqual({
      lowestPriceId: null,
      fastestId: null,
    });
    expect(bestOf([quote({ id: 'only' })])).toEqual({ lowestPriceId: null, fastestId: null });
  });

  it('never compares prices across currencies', () => {
    const qs = [quote({ id: 'a', price: '100.00', currency: 'USD', leadTimeDays: 5 }), quote({ id: 'b', price: '8000.00', currency: 'INR', leadTimeDays: 9 })];
    expect(bestOf(qs)).toEqual({ lowestPriceId: null, fastestId: 'a' });
  });

  it('ignores quotes that are no longer live', () => {
    const qs = [quote({ id: 'a', price: '10.00', status: 'withdrawn' }), quote({ id: 'b', price: '20.00' }), quote({ id: 'c', price: '30.00' })];
    expect(bestOf(qs).lowestPriceId).toBe('b');
  });

  it('compares prices exactly, in minor units', () => {
    expect(priceMinor('12500.5')).toBe(1250050);
    expect(priceMinor('0.10')).toBe(10);
    expect(priceMinor('7')).toBe(700);
  });

  it('a quote valid until today is not expired', () => {
    expect(isExpired('2027-01-15', '2027-01-15')).toBe(false);
    expect(isExpired('2027-01-14', '2027-01-15')).toBe(true);
  });

  it('a quote with no expiry never expires and shows a dash', () => {
    expect(isExpired(null, '2099-01-01')).toBe(false);
    expect(formatValidUntil(null)).toBe('—');
    expect(formatValidUntil('2027-01-31')).toBe('31 Jan 2027');
  });
});

describe('formatting', () => {
  it('money with Indian grouping for rupees', () => {
    expect(formatMoney('1234567.50', 'INR')).toBe('INR 12,34,567.50');
    expect(formatMoney('1234567.50', 'USD')).toBe('USD 1,234,567.50');
    expect(formatMoney('999.00', 'INR')).toBe('INR 999.00');
  });

  it('file sizes', () => {
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(2048)).toBe('2.0 KB');
    expect(formatBytes(5 * 1024 * 1024)).toBe('5.0 MB');
  });

  it('every job status has a label', () => {
    const all: JobStatus[] = ['draft', 'open', 'awarded', 'in_production', 'delivered', 'closed', 'cancelled'];
    for (const s of all) expect(JOB_STATUS[s].label.length).toBeGreaterThan(0);
  });
});

describe('vendor job header badges', () => {
  it('one badge when the job and the shop say the same thing', () => {
    expect(vendorHeaderBadges('awarded', 'awarded')).toEqual([{ label: 'Awarded', tone: 'ok' }]);
  });

  it('labelled badges when they differ', () => {
    expect(vendorHeaderBadges('open', 'quoted').map((b) => b.label)).toEqual(['Job: open for quotes', 'You: quoted']);
    expect(vendorHeaderBadges('in_production', 'awarded').map((b) => b.label)).toEqual(['Job: in production', 'You: awarded']);
  });
});

describe('unread marker', () => {
  it('sits before the first message from the other side that is unread', () => {
    expect(
      firstUnreadIndex([
        { mine: false, readAt: '2027-01-01' },
        { mine: true, readAt: null },
        { mine: false, readAt: null },
        { mine: false, readAt: null },
      ]),
    ).toBe(2);
    expect(firstUnreadIndex([{ mine: true, readAt: null }])).toBe(-1);
  });
});
