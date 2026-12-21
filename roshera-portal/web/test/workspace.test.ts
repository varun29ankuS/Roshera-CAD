import { describe, expect, it } from 'vitest';
import {
  aboveLowest,
  accountGroups,
  addressSearch,
  allowedSelection,
  diffRail,
  fileType,
  filterRail,
  jobStep,
  legacyTarget,
  newWaitingAccounts,
  nextIndex,
  parseAddress,
  relativeTime,
  safeNext,
  sortByActivity,
} from '../src/lib/workspace';
import type { OwnerJobListItem, UserListItem, VendorJobListItem } from '../src/types';

const JOB = '3f2b1c9e-1111-4a2b-9c3d-000000000001';
const SHOP = '3f2b1c9e-2222-4a2b-9c3d-000000000002';

const owner = (over: Partial<OwnerJobListItem>): OwnerJobListItem => ({
  access: 'client',
  id: 'j',
  title: 'Bracket',
  material: 'Aluminium 6061',
  quantity: 10,
  status: 'open',
  neededBy: null,
  createdAt: '2027-01-01T00:00:00.000Z',
  updatedAt: '2027-01-01T00:00:00.000Z',
  lastActivityAt: '2027-01-01T00:00:00.000Z',
  clientCompany: 'Asha Ltd',
  postedByRoshera: false,
  vendorCount: 2,
  quoteCount: 0,
  unread: 0,
  ...over,
});

const shopItem = (over: Partial<VendorJobListItem>): VendorJobListItem => ({
  access: 'vendor',
  id: 'j',
  title: 'Bracket',
  material: 'Aluminium 6061',
  quantity: 10,
  status: 'open',
  neededBy: null,
  createdAt: '2027-01-01T00:00:00.000Z',
  updatedAt: '2027-01-01T00:00:00.000Z',
  lastActivityAt: '2027-01-01T00:00:00.000Z',
  clientCompany: 'Asha Ltd',
  myStatus: 'invited',
  unread: 0,
  ...over,
});

const user = (over: Partial<UserListItem>): UserListItem => ({
  id: 'u',
  email: 'u@example.test',
  emailVerified: true,
  role: 'vendor',
  status: 'pending',
  fullName: 'Kiran',
  company: 'Kiran Works',
  phone: '',
  city: 'Pune',
  createdAt: '2027-01-01T00:00:00.000Z',
  invited: false,
  joined: true,
  ...over,
});

describe('the address selects what the workspace shows', () => {
  it('a job, with or without one conversation open', () => {
    expect(parseAddress(`?job=${JOB}`)).toEqual({ selection: { kind: 'job', jobId: JOB, thread: null }, settings: false });
    expect(parseAddress(`?job=${JOB}&thread=${SHOP}`).selection).toEqual({ kind: 'job', jobId: JOB, thread: SHOP });
  });

  it('the new-job form, an account, and the settings drawer over anything', () => {
    expect(parseAddress('?new=1').selection).toEqual({ kind: 'new' });
    expect(parseAddress('?account=abc').selection).toEqual({ kind: 'account', accountId: 'abc' });
    expect(parseAddress(`?job=${JOB}&settings=1`)).toEqual({ selection: { kind: 'job', jobId: JOB, thread: null }, settings: true });
    expect(parseAddress('').selection).toEqual({ kind: 'none' });
  });

  it('ignores malformed ids instead of passing them to the server', () => {
    expect(parseAddress('?job=../../etc').selection).toEqual({ kind: 'none' });
    expect(parseAddress(`?job=${JOB}&thread=<b>`).selection).toEqual({ kind: 'job', jobId: JOB, thread: null });
  });

  it('round-trips through the query string', () => {
    for (const s of ['', `?job=${JOB}`, `?job=${JOB}&thread=${SHOP}`, '?new=1', '?account=abc', '?settings=1', `?job=${JOB}&settings=1`]) {
      const a = parseAddress(s);
      expect(addressSearch(a.selection, a.settings)).toBe(s);
    }
  });

  it('only a client can open the new-job form and only an admin an account', () => {
    expect(allowedSelection({ kind: 'new' }, 'vendor')).toEqual({ kind: 'none' });
    expect(allowedSelection({ kind: 'new' }, 'client')).toEqual({ kind: 'new' });
    expect(allowedSelection({ kind: 'account', accountId: 'a' }, 'client')).toEqual({ kind: 'none' });
    expect(allowedSelection({ kind: 'account', accountId: 'a' }, 'admin')).toEqual({ kind: 'account', accountId: 'a' });
  });
});

describe('old addresses lead into the workspace', () => {
  it('job pages, including links in mails sent before the workspace', () => {
    expect(legacyTarget(`/jobs/${JOB}`, '')).toBe(`/?job=${JOB}`);
    expect(legacyTarget(`/jobs/${JOB}/`, '')).toBe(`/?job=${JOB}`);
    expect(legacyTarget(`/jobs/${JOB}`, `?thread=${SHOP}`)).toBe(`/?job=${JOB}&thread=${SHOP}`);
    expect(legacyTarget('/jobs/new', '')).toBe('/?new=1');
  });

  it('settings and the admin pages', () => {
    expect(legacyTarget('/settings', '')).toBe('/?settings=1');
    expect(legacyTarget('/admin', '')).toBe('/');
    expect(legacyTarget('/admin/jobs', '')).toBe('/');
    expect(legacyTarget('/admin/users/abc-1', '')).toBe('/?account=abc-1');
  });

  it('a malformed old address goes home; anything else is not an old address', () => {
    expect(legacyTarget('/jobs/%3Cscript%3E', '')).toBe('/');
    expect(legacyTarget('/', '')).toBeNull();
    expect(legacyTarget('/signin', '?next=%2F')).toBeNull();
  });
});

describe('signing in keeps the address a person came for', () => {
  it('a mail link to a job and a conversation survives sign-in', () => {
    const next = `/?job=${JOB}&thread=${SHOP}`;
    expect(safeNext(new URLSearchParams(`next=${encodeURIComponent(next)}`).get('next'))).toBe(next);
    expect(safeNext('/?new=1')).toBe('/?new=1');
  });

  it('never leaves the site', () => {
    expect(safeNext('https://evil.test/')).toBe('/');
    expect(safeNext('//evil.test/')).toBe('/');
    expect(safeNext('/\\evil.test/')).toBe('/');
    expect(safeNext(null)).toBe('/');
  });
});

describe('the rail', () => {
  it('orders by latest activity, then newest created', () => {
    const items = [
      owner({ id: 'a', lastActivityAt: '2027-01-02T00:00:00.000Z' }),
      owner({ id: 'b', lastActivityAt: '2027-01-05T00:00:00.000Z' }),
      owner({ id: 'c', lastActivityAt: '2027-01-02T00:00:00.000Z', createdAt: '2027-01-02T00:00:00.000Z' }),
    ];
    expect(sortByActivity(items).map((j) => j.id)).toEqual(['b', 'c', 'a']);
  });

  it('filters by status group and by words in the title, material or client', () => {
    const items = [
      owner({ id: 'draft', status: 'draft', title: 'Motor bracket' }),
      owner({ id: 'open', status: 'open', title: 'Gear housing', material: 'Cast iron' }),
      owner({ id: 'prod', status: 'in_production', title: 'Shaft' }),
      owner({ id: 'done', status: 'closed', title: 'Old bracket' }),
    ];
    expect(filterRail(items, '', 'active').map((j) => j.id)).toEqual(['draft', 'open', 'prod']);
    expect(filterRail(items, '', 'awarded').map((j) => j.id)).toEqual(['prod']);
    expect(filterRail(items, '', 'finished').map((j) => j.id)).toEqual(['done']);
    expect(filterRail(items, 'BRACKET', 'all').map((j) => j.id)).toEqual(['draft', 'done']);
    expect(filterRail(items, 'cast housing', 'all').map((j) => j.id)).toEqual(['open']);
    expect(filterRail(items, 'asha', 'all')).toHaveLength(4);
  });

  it('arrow keys, Home and End move within the list and stop at its ends', () => {
    expect(nextIndex(0, 'ArrowDown', 3)).toBe(1);
    expect(nextIndex(2, 'ArrowDown', 3)).toBe(2);
    expect(nextIndex(0, 'ArrowUp', 3)).toBe(0);
    expect(nextIndex(1, 'End', 3)).toBe(2);
    expect(nextIndex(2, 'Home', 3)).toBe(0);
    expect(nextIndex(0, 'Enter', 3)).toBeNull();
    expect(nextIndex(0, 'ArrowDown', 0)).toBeNull();
  });

  it("the admin's accounts: waiting first, longest waiting at the top; admins left out", () => {
    const g = accountGroups([
      user({ id: 'new', createdAt: '2027-01-03T00:00:00.000Z' }),
      user({ id: 'old', createdAt: '2027-01-01T00:00:00.000Z' }),
      user({ id: 'ok', status: 'approved', company: 'B' }),
      user({ id: 'off', status: 'suspended', company: 'A' }),
      user({ id: 'admin', status: 'approved', role: 'admin' }),
    ]);
    expect(g.waiting.map((u) => u.id)).toEqual(['old', 'new']);
    expect(g.others.map((u) => u.id)).toEqual(['ok', 'off']);
  });
});

describe('a live update changes the rail and says what arrived', () => {
  it('a job sent to a shop arrives highlighted, with a notice', () => {
    const d = diffRail([], [shopItem({ id: 'n', title: 'Hub', clientCompany: 'Asha Ltd' })], null);
    expect(d.arrived).toEqual(['n']);
    expect(d.notices).toEqual([{ jobId: 'n', text: 'New request from Asha Ltd: Hub' }]);
  });

  it("the client's own new job is highlighted but not announced", () => {
    const d = diffRail([], [owner({ id: 'mine' })], 'mine');
    expect(d).toEqual({ arrived: ['mine'], notices: [] });
  });

  it('new quotes and messages on a job that is not open are announced', () => {
    const prev = [owner({ id: 'a', title: 'Bracket' }), owner({ id: 'b', title: 'Shaft' })];
    const next = [owner({ id: 'a', title: 'Bracket', quoteCount: 2 }), owner({ id: 'b', title: 'Shaft', unread: 1 })];
    expect(diffRail(prev, next, null).notices).toEqual([
      { jobId: 'a', text: '2 new quotes on Bracket' },
      { jobId: 'b', text: 'New message on Shaft' },
    ]);
  });

  it('the open job shows its changes in place, so it is never announced', () => {
    const prev = [owner({ id: 'a' })];
    const next = [owner({ id: 'a', quoteCount: 1, unread: 3 })];
    expect(diffRail(prev, next, 'a').notices).toEqual([]);
  });

  it('read messages and own actions announce nothing', () => {
    const prev = [owner({ id: 'a', unread: 3, quoteCount: 1 })];
    const next = [owner({ id: 'a', unread: 0, quoteCount: 1, lastActivityAt: '2027-02-01T00:00:00.000Z' })];
    expect(diffRail(prev, next, null)).toEqual({ arrived: [], notices: [] });
  });

  it('a shop hears it won or lost, and when a job is cancelled', () => {
    const prev = [shopItem({ id: 'w', title: 'W', myStatus: 'quoted' }), shopItem({ id: 'l', title: 'L', myStatus: 'quoted' }), shopItem({ id: 'c', title: 'C' })];
    const next = [
      shopItem({ id: 'w', title: 'W', myStatus: 'awarded', status: 'awarded' }),
      shopItem({ id: 'l', title: 'L', myStatus: 'not_selected', status: 'awarded' }),
      shopItem({ id: 'c', title: 'C', status: 'cancelled' }),
    ];
    expect(diffRail(prev, next, null).notices.map((n) => n.text)).toEqual(['Awarded to you: W', 'Awarded to another shop: L', 'Cancelled: C']);
  });

  it('a new account waiting for approval is noticed once', () => {
    const a = user({ id: 'a' });
    const b = user({ id: 'b' });
    expect(newWaitingAccounts([a], [a, b]).map((u) => u.id)).toEqual(['b']);
    expect(newWaitingAccounts([a, b], [a, b])).toEqual([]);
    expect(newWaitingAccounts([], [user({ id: 'c', status: 'approved' })])).toEqual([]);
  });
});

describe('the step line', () => {
  it('draft, sent, quoted, awarded, in production, delivered', () => {
    expect(jobStep('draft', 0).at).toBe(0);
    expect(jobStep('open', 0).at).toBe(1);
    expect(jobStep('open', 2).at).toBe(2);
    expect(jobStep('awarded', 2).at).toBe(3);
    expect(jobStep('in_production', 1).at).toBe(4);
    expect(jobStep('delivered', 1)).toEqual({ at: 5, closed: false, cancelled: false });
  });

  it('a closed job has every step done; a cancelled one stands off the line', () => {
    expect(jobStep('closed', 1)).toEqual({ at: 5, closed: true, cancelled: false });
    expect(jobStep('cancelled', 1)).toEqual({ at: -1, closed: false, cancelled: true });
  });
});

describe('small readings', () => {
  const now = Date.parse('2027-01-10T12:00:00.000Z');
  it('relative times', () => {
    expect(relativeTime('2027-01-10T11:59:30.000Z', now)).toBe('just now');
    expect(relativeTime('2027-01-10T11:55:00.000Z', now)).toBe('5 min');
    expect(relativeTime('2027-01-10T09:00:00.000Z', now)).toBe('3 h');
    expect(relativeTime('2027-01-09T10:00:00.000Z', now)).toBe('yesterday');
    expect(relativeTime('2027-01-06T12:00:00.000Z', now)).toBe('4 days');
    expect(relativeTime('2026-12-01T12:00:00.000Z', now)).toBe('1 Dec');
    expect(relativeTime('not a date', now)).toBe('');
  });

  it('file type badges from the extension', () => {
    expect(fileType('housing rev B.STEP')).toBe('STEP');
    expect(fileType('a.stp')).toBe('STEP');
    expect(fileType('drawing.pdf')).toBe('PDF');
    expect(fileType('flat.dxf')).toBe('DXF');
    expect(fileType('photo.jpeg')).toBe('JPG');
    expect(fileType('noext')).toBe('FILE');
  });

  it('how much dearer than the lowest price', () => {
    expect(aboveLowest(11000_00, 10000_00)).toBe(10);
    expect(aboveLowest(10000_00, 10000_00)).toBeNull();
    expect(aboveLowest(5, 0)).toBeNull();
  });
});
