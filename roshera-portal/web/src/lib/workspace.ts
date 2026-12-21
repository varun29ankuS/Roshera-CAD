// The workspace's decisions, as pure functions (tested in test/workspace.test.ts): what the
// address selects, where old addresses lead, how the rail is filtered and ordered, what a fresh
// copy of the rail says arrived, and where a job stands on its step line.

import type { AccountStatus, ActivityItem, AdminOverview, JobListItem, JobStatus, Role, UserListItem } from '../types';

// ── The address ──────────────────────────────────────────────────────────────

export type Selection =
  | { kind: 'none' }
  | { kind: 'job'; jobId: string; thread: string | null }
  | { kind: 'new' }
  | { kind: 'account'; accountId: string }
  /** The admin adds a shop or a client. */
  | { kind: 'add'; as: 'vendor' | 'client' };

export interface WorkspaceAddress {
  selection: Selection;
  settings: boolean;
}

const ID = /^[A-Za-z0-9-]{1,64}$/;
const validId = (v: string | null): v is string => v !== null && ID.test(v);

/** What `?job=&thread=`, `?new=1`, `?account=`, `?add=` and `?settings=1` select. Unknown or malformed values select nothing. */
export function parseAddress(search: string): WorkspaceAddress {
  const q = new URLSearchParams(search);
  const settings = q.get('settings') === '1';
  const job = q.get('job');
  const account = q.get('account');
  let selection: Selection = { kind: 'none' };
  if (validId(job)) {
    const thread = q.get('thread');
    selection = { kind: 'job', jobId: job, thread: validId(thread) ? thread : null };
  } else if (q.get('new') === '1') {
    selection = { kind: 'new' };
  } else if (validId(account)) {
    selection = { kind: 'account', accountId: account };
  } else if (q.get('add') === 'vendor' || q.get('add') === 'client') {
    selection = { kind: 'add', as: q.get('add') === 'vendor' ? 'vendor' : 'client' };
  }
  return { selection, settings };
}

/** The query string for a selection (with the leading "?", or "" for nothing). */
export function addressSearch(selection: Selection, settings = false): string {
  const q = new URLSearchParams();
  switch (selection.kind) {
    case 'job':
      q.set('job', selection.jobId);
      if (selection.thread !== null) q.set('thread', selection.thread);
      break;
    case 'new':
      q.set('new', '1');
      break;
    case 'account':
      q.set('account', selection.accountId);
      break;
    case 'add':
      q.set('add', selection.as);
      break;
    case 'none':
      break;
  }
  if (settings) q.set('settings', '1');
  const s = q.toString();
  return s === '' ? '' : `?${s}`;
}

/** Which selections a role may make from the address; anything else falls back to nothing selected. */
export function allowedSelection(selection: Selection, role: Role): Selection {
  // A client starts their own jobs; the admin posts one in a client's name.
  if (selection.kind === 'new' && role === 'vendor') return { kind: 'none' };
  if ((selection.kind === 'account' || selection.kind === 'add') && role !== 'admin') return { kind: 'none' };
  return selection;
}

/**
 * Whether a signed-out visitor at this address sees the welcome page (the portal's front door)
 * rather than being sent to sign in: only the bare address. A link into a job, an account or
 * settings still goes to sign-in and back to it.
 */
export function isFrontDoor(pathname: string, search: string): boolean {
  if (pathname !== '/') return false;
  const q = new URLSearchParams(search);
  return !['job', 'thread', 'new', 'account', 'add', 'settings'].some((k) => q.has(k));
}

/**
 * Addresses from before the workspace (bookmarks, and links in mails already sent) and where they
 * lead now. Returns null for an address that is not an old one.
 */
export function legacyTarget(pathname: string, search: string): string | null {
  const path = pathname.replace(/\/+$/, '') || '/';
  const keep = new URLSearchParams(search);
  const thread = keep.get('thread');
  if (path === '/jobs/new') return `/${addressSearch({ kind: 'new' })}`;
  const job = /^\/jobs\/([^/]+)$/.exec(path)?.[1];
  if (job !== undefined) {
    const id = decodeURIComponent(job);
    return validId(id) ? `/${addressSearch({ kind: 'job', jobId: id, thread: validId(thread) ? thread : null })}` : '/';
  }
  if (path === '/settings') return `/${addressSearch({ kind: 'none' }, true)}`;
  if (path === '/admin' || path === '/admin/jobs') return '/';
  const user = /^\/admin\/users\/([^/]+)$/.exec(path)?.[1];
  if (user !== undefined) {
    const id = decodeURIComponent(user);
    return validId(id) ? `/${addressSearch({ kind: 'account', accountId: id })}` : '/';
  }
  return null;
}

/**
 * Where to go after signing in: the `next` address the sign-in page was given (a mail link such as
 * /?job=<id>&thread=<shop> survives sign-in), but only a path on this site.
 */
export function safeNext(next: string | null): string {
  return next !== null && next.startsWith('/') && !next.startsWith('//') && !next.startsWith('/\\') ? next : '/';
}

// ── The rail ─────────────────────────────────────────────────────────────────

export type StatusFilter = 'all' | 'active' | 'draft' | 'open' | 'awarded' | 'finished';

export const STATUS_FILTERS: Array<{ key: StatusFilter; label: string }> = [
  { key: 'all', label: 'All' },
  { key: 'active', label: 'Active' },
  { key: 'draft', label: 'Drafts' },
  { key: 'open', label: 'Quoting' },
  { key: 'awarded', label: 'Awarded' },
  { key: 'finished', label: 'Finished' },
];

const FINISHED: readonly JobStatus[] = ['delivered', 'closed', 'cancelled'];

export function matchesStatus(status: JobStatus, filter: StatusFilter): boolean {
  switch (filter) {
    case 'all':
      return true;
    case 'active':
      return !FINISHED.includes(status);
    case 'draft':
      return status === 'draft';
    case 'open':
      return status === 'open';
    case 'awarded':
      return status === 'awarded' || status === 'in_production';
    case 'finished':
      return FINISHED.includes(status);
  }
}

/** Latest activity first; then newest created. Never reorders equal items unpredictably. */
export function sortByActivity<T extends { lastActivityAt: string; createdAt: string; id: string }>(items: T[]): T[] {
  return [...items].sort(
    (a, b) =>
      b.lastActivityAt.localeCompare(a.lastActivityAt) || b.createdAt.localeCompare(a.createdAt) || a.id.localeCompare(b.id),
  );
}

/** Words typed in the search box must all appear in the title, material or client company. */
export function filterRail<T extends JobListItem>(items: T[], query: string, status: StatusFilter): T[] {
  const words = query.toLowerCase().split(/\s+/).filter((w) => w !== '');
  return items.filter((j) => {
    if (!matchesStatus(j.status, status)) return false;
    const hay = `${j.title} ${j.material} ${j.clientCompany}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

export function filterAccounts(items: UserListItem[], query: string): UserListItem[] {
  const words = query.toLowerCase().split(/\s+/).filter((w) => w !== '');
  return items.filter((u) => {
    const hay = `${u.fullName} ${u.company} ${u.email} ${u.city ?? ''}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/** Added by an admin, approved, and no password set yet. */
export function isInvitedNotJoined(u: { status: AccountStatus; joined: boolean }): boolean {
  return u.status === 'approved' && !u.joined;
}

/**
 * The admin's account groups: waiting for approval first (oldest first, so nobody waits longest),
 * then people invited who have not joined yet (newest first), then everyone else.
 */
export function accountGroups(items: UserListItem[]): { waiting: UserListItem[]; invited: UserListItem[]; others: UserListItem[] } {
  const people = items.filter((u) => u.role !== 'admin');
  const waiting = people.filter((u) => u.status === 'pending').sort((a, b) => a.createdAt.localeCompare(b.createdAt));
  const invited = people.filter(isInvitedNotJoined).sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  const order: Record<AccountStatus, number> = { pending: 0, approved: 1, suspended: 2 };
  const others = people
    .filter((u) => u.status !== 'pending' && !isInvitedNotJoined(u))
    .sort((a, b) => order[a.status] - order[b.status] || a.company.localeCompare(b.company));
  return { waiting, invited, others };
}

/** The next item for a key press in the rail (arrows, Home, End), or null for other keys. */
export function nextIndex(current: number, key: string, length: number): number | null {
  if (length === 0) return null;
  switch (key) {
    case 'ArrowDown':
      return Math.min(length - 1, current + 1);
    case 'ArrowUp':
      return Math.max(0, current - 1);
    case 'Home':
      return 0;
    case 'End':
      return length - 1;
    default:
      return null;
  }
}

// ── What arrived ─────────────────────────────────────────────────────────────

export interface Arrival {
  jobId: string;
  text: string;
}

const plural = (n: number, one: string, many: string): string => (n === 1 ? one : `${n} ${many}`);

/**
 * Compare the rail before and after a live update. Returns the jobs to highlight (new ones) and
 * a short notice for each job that changed but is not the one open on screen (the open one shows
 * its change in place). Built from the data, not from the events, so a person's own actions --
 * which also produce events -- never announce themselves.
 */
export function diffRail(prev: JobListItem[], next: JobListItem[], openJobId: string | null): { arrived: string[]; notices: Arrival[] } {
  const before = new Map(prev.map((j) => [j.id, j]));
  const arrived: string[] = [];
  const notices: Arrival[] = [];
  for (const j of next) {
    const old = before.get(j.id);
    const open = j.id === openJobId;
    if (old === undefined) {
      arrived.push(j.id);
      if (!open && j.access === 'vendor') notices.push({ jobId: j.id, text: `New request from ${j.clientCompany}: ${j.title}` });
      continue;
    }
    if (open) continue;
    const moreUnread = j.unread - old.unread;
    if (moreUnread > 0) notices.push({ jobId: j.id, text: `${plural(moreUnread, 'New message', 'new messages')} on ${j.title}` });
    if (j.access !== 'vendor' && old.access !== 'vendor' && j.quoteCount > old.quoteCount) {
      const n = j.quoteCount - old.quoteCount;
      notices.push({ jobId: j.id, text: `${plural(n, 'New quote', 'new quotes')} on ${j.title}` });
    }
    if (j.access === 'vendor' && old.access === 'vendor' && j.myStatus !== old.myStatus) {
      if (j.myStatus === 'awarded') notices.push({ jobId: j.id, text: `Awarded to you: ${j.title}` });
      else if (j.myStatus === 'not_selected') notices.push({ jobId: j.id, text: `Awarded to another shop: ${j.title}` });
    }
    if (j.status !== old.status && j.status === 'cancelled') notices.push({ jobId: j.id, text: `Cancelled: ${j.title}` });
    else if (j.status !== old.status && (j.status === 'in_production' || j.status === 'delivered')) {
      notices.push({ jobId: j.id, text: `${j.status === 'delivered' ? 'Delivered' : 'In production'}: ${j.title}` });
    }
  }
  return { arrived, notices };
}

/** New accounts waiting for approval since the last copy (admin rail). */
export function newWaitingAccounts(prev: UserListItem[], next: UserListItem[]): UserListItem[] {
  const seen = new Set(prev.filter((u) => u.status === 'pending').map((u) => u.id));
  return next.filter((u) => u.status === 'pending' && !seen.has(u.id));
}

// ── The step line ────────────────────────────────────────────────────────────

export const STEPS = ['Draft', 'Sent', 'Quoted', 'Awarded', 'In production', 'Delivered'] as const;

export interface StepState {
  /** Index into STEPS of the step the job is at. */
  at: number;
  /** Every step done (the client closed the job after delivery). */
  closed: boolean;
  cancelled: boolean;
}

/**
 * Where a job stands: draft -> sent -> quoted -> awarded -> in production -> delivered. "Sent" and
 * "quoted" are both the open status, told apart by whether any quote is current.
 */
export function jobStep(status: JobStatus, currentQuotes: number): StepState {
  switch (status) {
    case 'draft':
      return { at: 0, closed: false, cancelled: false };
    case 'open':
      return { at: currentQuotes > 0 ? 2 : 1, closed: false, cancelled: false };
    case 'awarded':
      return { at: 3, closed: false, cancelled: false };
    case 'in_production':
      return { at: 4, closed: false, cancelled: false };
    case 'delivered':
      return { at: 5, closed: false, cancelled: false };
    case 'closed':
      return { at: 5, closed: true, cancelled: false };
    case 'cancelled':
      return { at: -1, closed: false, cancelled: true };
  }
}

// ── Small readings ───────────────────────────────────────────────────────────

/** "just now", "5 min", "3 h", "yesterday", "4 days", then the date. */
export function relativeTime(iso: string, nowMs: number): string {
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return '';
  const s = Math.max(0, Math.round((nowMs - then) / 1000));
  if (s < 60) return 'just now';
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} h`;
  const d = Math.floor(h / 24);
  if (d === 1) return 'yesterday';
  if (d < 7) return `${d} days`;
  return new Date(then).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
}

const FILE_TYPES: Record<string, string> = {
  step: 'STEP',
  stp: 'STEP',
  iges: 'IGES',
  igs: 'IGES',
  stl: 'STL',
  pdf: 'PDF',
  dxf: 'DXF',
  dwg: 'DWG',
  png: 'PNG',
  jpg: 'JPG',
  jpeg: 'JPG',
};

/** The short type badge for a file name, from its extension. */
export function fileType(fileName: string): string {
  const ext = /\.([A-Za-z0-9]+)$/.exec(fileName)?.[1]?.toLowerCase() ?? '';
  return FILE_TYPES[ext] ?? (ext === '' ? 'FILE' : ext.toUpperCase().slice(0, 4));
}

/** How much dearer a price is than the lowest, as a whole percentage; null when not comparable. */
export function aboveLowest(priceMinor: number, lowestMinor: number): number | null {
  if (lowestMinor <= 0 || priceMinor <= lowestMinor) return null;
  return Math.round(((priceMinor - lowestMinor) / lowestMinor) * 100);
}

// ── The admin's home ─────────────────────────────────────────────────────────

export interface StartStep {
  title: string;
  done: boolean;
  /** What the count behind the tick says, e.g. "2 shops on the portal". */
  detail: string;
}

/**
 * Getting started, ticked from the real counts: shops added, clients added, a job sent to shops,
 * a job awarded. `next` is the first step not done (null once all are).
 */
export function gettingStarted(o: AdminOverview): { steps: StartStep[]; next: number | null } {
  const shops = o.shops.joined + o.shops.invited;
  const clients = o.clients.joined + o.clients.invited;
  const awaiting = o.jobs.byStatus.open;
  const steps: StartStep[] = [
    { title: 'Add your shops', done: shops > 0, detail: shops > 0 ? `${countOf(shops, 'shop', 'shops')} added` : 'No shops yet' },
    { title: 'Add your clients', done: clients > 0, detail: clients > 0 ? `${countOf(clients, 'client', 'clients')} added` : 'No clients yet' },
    {
      title: 'A client posts a job and sends it to shops',
      done: o.jobs.sent > 0,
      detail: o.jobs.sent > 0 ? `${countOf(o.jobs.sent, 'job', 'jobs')} sent to shops` : 'No job sent yet',
    },
    {
      title: 'Shops quote, the client awards',
      done: o.jobs.awarded > 0,
      detail: o.jobs.awarded > 0 ? `${countOf(o.jobs.awarded, 'job', 'jobs')} awarded` : awaiting > 0 ? `${countOf(awaiting, 'job', 'jobs')} out for quotes` : 'Nothing awarded yet',
    },
  ];
  const next = steps.findIndex((s) => !s.done);
  return { steps, next: next < 0 ? null : next };
}

/** "1 shop" / "3 shops". */
function countOf(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** Hours as people say them: "40 min", "5.5 h", "3.2 days". */
export function formatHours(hours: number): string {
  if (hours < 1) return `${Math.max(1, Math.round(hours * 60))} min`;
  if (hours < 48) return `${Math.round(hours * 10) / 10} h`;
  return `${Math.round((hours / 24) * 10) / 10} days`;
}

/** One line of recent activity and the workspace address it opens. */
export function activityLine(a: ActivityItem): { text: string; to: string } {
  const role = (r: 'client' | 'vendor') => (r === 'vendor' ? 'Shop' : 'Client');
  switch (a.kind) {
    case 'signup':
      return { text: `${role(a.role)} signed up: ${a.company}`, to: addressSearch({ kind: 'account', accountId: a.accountId }) };
    case 'invited':
      return { text: `${role(a.role)} added: ${a.company}`, to: addressSearch({ kind: 'account', accountId: a.accountId }) };
    case 'joined':
      return { text: `${a.company} set a password and joined`, to: addressSearch({ kind: 'account', accountId: a.accountId }) };
    case 'job_posted':
      return {
        text: a.byRoshera ? `Job posted for ${a.clientCompany}: ${a.title}` : `${a.clientCompany} started a job: ${a.title}`,
        to: addressSearch({ kind: 'job', jobId: a.jobId, thread: null }),
      };
    case 'job_sent':
      return { text: `${a.title} sent to ${countOf(a.shops, 'shop', 'shops')}`, to: addressSearch({ kind: 'job', jobId: a.jobId, thread: null }) };
    case 'quote':
      return { text: `${a.vendorCompany} quoted on ${a.title}`, to: addressSearch({ kind: 'job', jobId: a.jobId, thread: a.vendorId }) };
    case 'award':
      return { text: `${a.title} awarded to ${a.vendorCompany}`, to: addressSearch({ kind: 'job', jobId: a.jobId, thread: a.vendorId }) };
  }
}

/** The first word of a person's name, for a greeting. */
export function firstName(fullName: string): string {
  return fullName.trim().split(/\s+/)[0] ?? '';
}
