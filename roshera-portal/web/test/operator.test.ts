import { describe, expect, it } from 'vitest';
import { validateInvite, type InviteForm } from '../src/lib/validation';
import {
  accountGroups,
  activityLine,
  addressSearch,
  allowedSelection,
  firstName,
  formatHours,
  gettingStarted,
  isFrontDoor,
  parseAddress,
} from '../src/lib/workspace';
import type { AdminOverview, UserListItem } from '../src/types';

const ID = '3f2b1c9e-1111-4a2b-9c3d-000000000001';
const SHOP = '3f2b1c9e-2222-4a2b-9c3d-000000000002';

const user = (over: Partial<UserListItem>): UserListItem => ({
  id: 'u',
  email: 'u@example.test',
  emailVerified: true,
  role: 'vendor',
  status: 'approved',
  fullName: 'Kiran',
  company: 'Kiran Works',
  phone: '',
  city: 'Pune',
  createdAt: '2027-01-01T00:00:00.000Z',
  invited: false,
  joined: true,
  ...over,
});

const overview = (over: Partial<AdminOverview> = {}): AdminOverview => ({
  shops: { joined: 0, invited: 0, waiting: 0 },
  clients: { joined: 0, invited: 0, waiting: 0 },
  jobs: { total: 0, byStatus: { draft: 0, open: 0, awarded: 0, in_production: 0, delivered: 0, closed: 0, cancelled: 0 }, sent: 0, awarded: 0 },
  quotesLast7Days: 0,
  medianHoursToFirstQuote: null,
  jobsWithAQuote: 0,
  activity: [],
  signupLinks: { vendor: 'http://x/signup?as=vendor', client: 'http://x/signup?as=client' },
  ...over,
});

describe('the admin adds people from the workspace', () => {
  it('?add=vendor and ?add=client select the add form; anything else selects nothing', () => {
    expect(parseAddress('?add=vendor').selection).toEqual({ kind: 'add', as: 'vendor' });
    expect(parseAddress('?add=client').selection).toEqual({ kind: 'add', as: 'client' });
    expect(parseAddress('?add=admin').selection).toEqual({ kind: 'none' });
    expect(addressSearch({ kind: 'add', as: 'vendor' })).toBe('?add=vendor');
  });

  it('only the admin may add people; the admin and clients may start a job, shops may not', () => {
    expect(allowedSelection({ kind: 'add', as: 'vendor' }, 'client')).toEqual({ kind: 'none' });
    expect(allowedSelection({ kind: 'add', as: 'client' }, 'vendor')).toEqual({ kind: 'none' });
    expect(allowedSelection({ kind: 'add', as: 'client' }, 'admin')).toEqual({ kind: 'add', as: 'client' });
    expect(allowedSelection({ kind: 'new' }, 'admin')).toEqual({ kind: 'new' });
    expect(allowedSelection({ kind: 'new' }, 'vendor')).toEqual({ kind: 'none' });
  });

  it('invited people who have not joined have their own group, apart from waiting and joined', () => {
    const g = accountGroups([
      user({ id: 'wait', status: 'pending', joined: true }),
      user({ id: 'inv-old', invited: true, joined: false, createdAt: '2027-01-01T00:00:00.000Z' }),
      user({ id: 'inv-new', invited: true, joined: false, createdAt: '2027-01-05T00:00:00.000Z' }),
      user({ id: 'joined', invited: true, joined: true }),
      user({ id: 'self', invited: false, joined: true, company: 'A' }),
      user({ id: 'admin', role: 'admin' }),
    ]);
    expect(g.waiting.map((u) => u.id)).toEqual(['wait']);
    expect(g.invited.map((u) => u.id)).toEqual(['inv-new', 'inv-old']);
    expect(g.others.map((u) => u.id).sort()).toEqual(['joined', 'self']);
  });

  it('the add form asks what sign-up asks, without a password; shops also give processes and city', () => {
    const base: InviteForm = { fullName: 'Ravi', company: 'Ravi Works', email: 'ravi@works.in', phone: '+91 98765 43210', vendor: { processes: [], materials: '', city: '', capabilityNote: '' } };
    expect(validateInvite(base, 'client')).toEqual({});
    expect(Object.keys(validateInvite(base, 'vendor')).sort()).toEqual(['city', 'processes']);
    expect(validateInvite({ ...base, email: 'not-an-email' }, 'client').email).toBeDefined();
    expect(validateInvite({ ...base, phone: '' }, 'client').phone).toBeDefined();
  });
});

describe('the admin home', () => {
  it('getting started ticks each step from the real counts and points at the first not done', () => {
    expect(gettingStarted(overview()).next).toBe(0);
    const shops = overview({ shops: { joined: 0, invited: 2, waiting: 0 } });
    expect(gettingStarted(shops).next).toBe(1);
    expect(gettingStarted(shops).steps[0]).toMatchObject({ done: true, detail: '2 shops added' });
    expect(gettingStarted(shops).steps[1]).toMatchObject({ done: false, detail: 'No clients yet' });
    const sent = overview({
      shops: { joined: 1, invited: 0, waiting: 0 },
      clients: { joined: 0, invited: 1, waiting: 3 },
      jobs: { ...overview().jobs, sent: 1, byStatus: { ...overview().jobs.byStatus, open: 1 } },
    });
    expect(gettingStarted(sent).next).toBe(3);
    expect(gettingStarted(sent).steps[3]?.detail).toBe('1 job out for quotes');
    expect(gettingStarted({ ...sent, jobs: { ...sent.jobs, awarded: 1 } }).next).toBeNull();
    // People waiting for approval are not "added" until approved.
    expect(gettingStarted(overview({ clients: { joined: 0, invited: 0, waiting: 4 } })).steps[1]?.done).toBe(false);
  });

  it('each activity line opens the right thing', () => {
    expect(activityLine({ kind: 'invited', at: '', accountId: ID, role: 'vendor', company: 'Ravi Works' })).toEqual({ text: 'Shop added: Ravi Works', to: `?account=${ID}` });
    expect(activityLine({ kind: 'signup', at: '', accountId: ID, role: 'client', company: 'Asha' }).text).toBe('Client signed up: Asha');
    expect(activityLine({ kind: 'job_sent', at: '', jobId: ID, title: 'Bracket', clientCompany: 'Asha', shops: 3 })).toEqual({ text: 'Bracket sent to 3 shops', to: `?job=${ID}` });
    expect(activityLine({ kind: 'quote', at: '', jobId: ID, title: 'Bracket', vendorId: SHOP, vendorCompany: 'Ravi Works' })).toEqual({
      text: 'Ravi Works quoted on Bracket',
      to: `?job=${ID}&thread=${SHOP}`,
    });
    expect(activityLine({ kind: 'job_posted', at: '', jobId: ID, title: 'Flange', clientCompany: 'Asha', byRoshera: true }).text).toBe('Job posted for Asha: Flange');
    expect(activityLine({ kind: 'award', at: '', jobId: ID, title: 'Flange', vendorId: SHOP, vendorCompany: 'Ravi Works' }).text).toBe('Flange awarded to Ravi Works');
  });

  it('reads hours as people say them, and greets by first name', () => {
    expect(formatHours(0.25)).toBe('15 min');
    expect(formatHours(4.5)).toBe('4.5 h');
    expect(formatHours(72)).toBe('3 days');
    expect(firstName('  Varun  Sharma ')).toBe('Varun');
    expect(firstName('')).toBe('');
  });
});

describe('the front door', () => {
  it('a signed-out visitor at the bare address sees the welcome page; links into the workspace go to sign-in', () => {
    expect(isFrontDoor('/', '')).toBe(true);
    expect(isFrontDoor('/', '?utm_source=whatsapp')).toBe(true);
    expect(isFrontDoor('/', `?job=${ID}`)).toBe(false);
    expect(isFrontDoor('/', `?job=${ID}&thread=${SHOP}`)).toBe(false);
    expect(isFrontDoor('/', '?settings=1')).toBe(false);
    expect(isFrontDoor('/', '?new=1')).toBe(false);
    expect(isFrontDoor('/jobs/x', '')).toBe(false);
  });
});
