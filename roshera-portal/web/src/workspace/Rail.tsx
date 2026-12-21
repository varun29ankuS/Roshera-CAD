import { useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { Link } from 'react-router';
import { groupVendorJobs } from '../lib/status';
import {
  accountGroups,
  addressSearch,
  filterAccounts,
  filterRail,
  isInvitedNotJoined,
  nextIndex,
  relativeTime,
  sortByActivity,
  STATUS_FILTERS,
  type StatusFilter,
} from '../lib/workspace';
import type { AccountStatus, JobListItem, OwnerJobListItem, Role, UserListItem, VendorJobListItem } from '../types';
import { StatusChip, useNow } from './parts';

/**
 * Arrow keys, Home and End move focus between the rail's items (Enter or a click opens one). Moving
 * focus never opens a job, so scanning a shop's rail does not mark its new requests as opened.
 */
function useRovingRail(): { listRef: RefObject<HTMLDivElement | null>; onKeyDown(e: KeyboardEvent): void } {
  const listRef = useRef<HTMLDivElement | null>(null);
  return {
    listRef,
    onKeyDown(e) {
      const root = listRef.current;
      if (root === null) return;
      const items = Array.from(root.querySelectorAll<HTMLAnchorElement>('a.ri'));
      const current = items.findIndex((el) => el === document.activeElement);
      const next = nextIndex(current < 0 ? 0 : current, e.key, items.length);
      if (next === null) return;
      e.preventDefault();
      for (const el of items) el.tabIndex = -1;
      const target = items[next];
      if (target !== undefined) {
        target.tabIndex = 0;
        target.focus();
      }
    },
  };
}

function RailItem({
  to,
  selected,
  highlight,
  isNew,
  tabbable,
  children,
}: {
  to: string;
  selected: boolean;
  highlight: boolean;
  isNew?: boolean;
  tabbable: boolean;
  children: ReactNode;
}) {
  return (
    <li>
      <Link
        to={to}
        className={`ri${selected ? ' sel' : ''}${highlight ? ' arrive' : ''}${isNew === true ? ' new' : ''}`}
        aria-current={selected ? 'page' : undefined}
        tabIndex={tabbable ? 0 : -1}
      >
        {children}
      </Link>
    </li>
  );
}

function Count({ n, label }: { n: number; label: string }) {
  return (
    <span className="ri-count" aria-label={`${n} ${label}`}>
      {n}
    </span>
  );
}

function OwnerRow({ j, now }: { j: OwnerJobListItem; now: number }) {
  return (
    <>
      <span className="ri-top">
        <span className="ri-title">{j.title}</span>
        <time dateTime={j.lastActivityAt}>{relativeTime(j.lastActivityAt, now)}</time>
      </span>
      <span className="ri-sub">
        {j.access === 'admin' ? `${j.clientCompany}, ` : ''}
        {j.material} × {j.quantity}
      </span>
      <span className="ri-meta">
        <StatusChip status={j.status} />
        {j.postedByRoshera && <span className="ri-q by">{j.access === 'client' ? 'Posted by Roshera' : 'Posted by you'}</span>}
        {j.status !== 'draft' && (
          <span className="ri-q">
            {j.quoteCount} {j.quoteCount === 1 ? 'quote' : 'quotes'} · {j.vendorCount} {j.vendorCount === 1 ? 'shop' : 'shops'}
          </span>
        )}
        {j.unread > 0 && <Count n={j.unread} label="unread messages" />}
      </span>
    </>
  );
}

const SELF: Record<VendorJobListItem['myStatus'], string> = {
  invited: 'New request',
  viewed: 'Not quoted yet',
  quoted: 'You quoted',
  declined: 'You declined',
  awarded: 'Awarded to you',
  not_selected: 'Not selected',
};

function VendorRow({ j, now }: { j: VendorJobListItem; now: number }) {
  return (
    <>
      <span className="ri-top">
        <span className="ri-title">
          {j.myStatus === 'invited' && <i className="new-dot" aria-hidden="true" />}
          {j.title}
        </span>
        <time dateTime={j.lastActivityAt}>{relativeTime(j.lastActivityAt, now)}</time>
      </span>
      <span className="ri-sub">
        {j.clientCompany}, {j.material} × {j.quantity}
      </span>
      <span className="ri-meta">
        {j.status === 'open' || j.myStatus === 'awarded' ? (
          <span className={`chip ${j.myStatus === 'invited' ? 'blue' : j.myStatus === 'awarded' ? 'ok' : 'neutral'}`}>{SELF[j.myStatus]}</span>
        ) : (
          <StatusChip status={j.status} />
        )}
        {j.unread > 0 && <Count n={j.unread} label="unread messages" />}
      </span>
    </>
  );
}

const VENDOR_RAIL_GROUPS = [
  { key: 'new', title: 'To quote' },
  { key: 'quoted', title: 'Quoted' },
  { key: 'awarded', title: 'Awarded to you' },
  { key: 'past', title: 'Declined, not selected or closed' },
] as const;

interface JobRailProps {
  role: Role;
  jobs: JobListItem[] | null;
  error: string | null;
  selectedJobId: string | null;
  highlights: Set<string>;
  newSelected: boolean;
  onRetry(): void;
}

/** The client's and the shop's rail: their jobs, latest activity first. */
export function JobRail({ role, jobs, error, selectedJobId, highlights, newSelected, onRetry }: JobRailProps) {
  const now = useNow();
  const [query, setQuery] = useState('');
  const [status, setStatus] = useState<StatusFilter>('all');
  const { listRef, onKeyDown } = useRovingRail();
  const sorted = jobs === null ? [] : sortByActivity(jobs);
  const shown = filterRail(sorted, query, role === 'client' ? status : 'all');
  // The selected item (or the first) is the one Tab lands on.
  const tabbableId = shown.some((j) => j.id === selectedJobId) ? selectedJobId : (shown[0]?.id ?? null);
  const item = (j: JobListItem) => (
    <RailItem
      key={j.id}
      to={`/${addressSearch({ kind: 'job', jobId: j.id, thread: null })}`}
      selected={j.id === selectedJobId}
      highlight={highlights.has(j.id)}
      isNew={j.access === 'vendor' && j.myStatus === 'invited'}
      tabbable={j.id === tabbableId}
    >
      {j.access === 'vendor' ? <VendorRow j={j} now={now} /> : <OwnerRow j={j} now={now} />}
    </RailItem>
  );

  const total = jobs?.length ?? 0;
  const newCount = jobs?.filter((j) => j.access === 'vendor' && j.myStatus === 'invited').length ?? 0;

  return (
    <div className="rail-in">
      <div className="rail-head">
        <h2 className="rail-title">
          {role === 'vendor' ? 'Requests' : 'Jobs'} <span className="count">{total}</span>
          {newCount > 0 && <span className="chip blue">{newCount} new</span>}
        </h2>
        {role === 'client' && (
          <Link className={`btn small${newSelected ? ' ghost' : ''}`} to="/?new=1" aria-current={newSelected ? 'page' : undefined}>
            New job
          </Link>
        )}
      </div>
      {total > 0 && (
        <div className="rail-tools">
          <label className="sr-only" htmlFor="rail-search">
            Search {role === 'vendor' ? 'requests' : 'jobs'}
          </label>
          <input
            id="rail-search"
            type="search"
            className="search"
            placeholder={role === 'vendor' ? 'Search title, client, material' : 'Search title or material'}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          {role === 'client' && (
            <div className="filters" role="group" aria-label="Show jobs">
              {STATUS_FILTERS.map((f) => (
                <button key={f.key} type="button" aria-pressed={status === f.key} onClick={() => setStatus(f.key)}>
                  {f.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      <div className="rail-list" ref={listRef} onKeyDown={onKeyDown}>
        {error !== null && (
          <div className="rail-note bad" role="alert">
            {error}{' '}
            <button type="button" className="linklike" onClick={onRetry}>
              Try again
            </button>
          </div>
        )}
        {jobs === null && error === null && <p className="rail-note">Loading…</p>}
        {jobs !== null && total === 0 && (
          <p className="rail-note">{role === 'vendor' ? 'No requests yet.' : 'No jobs yet.'}</p>
        )}
        {jobs !== null && total > 0 && shown.length === 0 && <p className="rail-note">Nothing matches. Clear the search or choose All.</p>}
        {role === 'vendor' ? (
          (() => {
            const groups = groupVendorJobs(shown.filter((j): j is VendorJobListItem => j.access === 'vendor'));
            return VENDOR_RAIL_GROUPS.map((g) =>
              groups[g.key].length === 0 ? null : (
                <section key={g.key} className="rail-group" aria-labelledby={`rg-${g.key}`}>
                  <h3 id={`rg-${g.key}`}>
                    {g.title} <span className="count">{groups[g.key].length}</span>
                  </h3>
                  <ul>{groups[g.key].map(item)}</ul>
                </section>
              ),
            );
          })()
        ) : (
          <ul>{shown.map(item)}</ul>
        )}
      </div>
    </div>
  );
}

const ACCOUNT_TONE: Record<AccountStatus, string> = { pending: 'amber', approved: 'ok', suspended: 'bad' };
const ACCOUNT_LABEL: Record<AccountStatus, string> = { pending: 'Waiting', approved: 'Approved', suspended: 'Suspended' };

function AccountRow({ u, now }: { u: UserListItem; now: number }) {
  return (
    <>
      <span className="ri-top">
        <span className="ri-title">{u.company}</span>
        <time dateTime={u.createdAt}>{relativeTime(u.createdAt, now)}</time>
      </span>
      <span className="ri-sub">
        {u.fullName}
        {u.city !== null && u.city !== '' ? `, ${u.city}` : ''}
      </span>
      <span className="ri-meta">
        <span className="chip neutral">{u.role === 'vendor' ? 'Shop' : 'Client'}</span>
        {isInvitedNotJoined(u) ? (
          <span className="chip amber">Invited, not joined</span>
        ) : (
          <span className={`chip ${ACCOUNT_TONE[u.status]}`}>{ACCOUNT_LABEL[u.status]}</span>
        )}
        {!u.emailVerified && !isInvitedNotJoined(u) && <span className="ri-q bad">email not confirmed</span>}
      </span>
    </>
  );
}

interface AdminRailProps {
  jobs: JobListItem[] | null;
  accounts: UserListItem[] | null;
  error: string | null;
  selectedJobId: string | null;
  selectedAccountId: string | null;
  /** What the pane shows besides a job or an account: adding a person, or a new job. */
  adding: 'vendor' | 'client' | 'job' | null;
  highlights: Set<string>;
  onRetry(): void;
}

/** The admin's rail: accounts waiting for approval, every job, and every other account. */
export function AdminRail({ jobs, accounts, error, selectedJobId, selectedAccountId, adding, highlights, onRetry }: AdminRailProps) {
  const now = useNow();
  const [query, setQuery] = useState('');
  const { listRef, onKeyDown } = useRovingRail();
  const groups = accountGroups(filterAccounts(accounts ?? [], query));
  const shownJobs = filterRail(sortByActivity(jobs ?? []), query, 'all');
  const firstId = groups.waiting[0]?.id ?? groups.invited[0]?.id ?? shownJobs[0]?.id ?? groups.others[0]?.id ?? null;
  const selectedId = selectedJobId ?? selectedAccountId;
  const visible = new Set([...groups.waiting, ...groups.invited, ...groups.others].map((u) => u.id).concat(shownJobs.map((j) => j.id)));
  const tabbableId = selectedId !== null && visible.has(selectedId) ? selectedId : firstId;

  const accountItem = (u: UserListItem) => (
    <RailItem
      key={u.id}
      to={`/${addressSearch({ kind: 'account', accountId: u.id })}`}
      selected={u.id === selectedAccountId}
      highlight={highlights.has(u.id)}
      tabbable={u.id === tabbableId}
    >
      <AccountRow u={u} now={now} />
    </RailItem>
  );

  return (
    <div className="rail-in">
      <div className="rail-head">
        <h2 className="rail-title">Portal</h2>
        <Link className="btn small ghost" to="/" aria-label="Portal home: figures and activity">
          Home
        </Link>
      </div>
      <div className="rail-actions" role="group" aria-label="Bring people in">
        <Link className="btn small" to={`/${addressSearch({ kind: 'add', as: 'vendor' })}`} aria-current={adding === 'vendor' ? 'page' : undefined}>
          + Add a shop
        </Link>
        <Link className="btn small" to={`/${addressSearch({ kind: 'add', as: 'client' })}`} aria-current={adding === 'client' ? 'page' : undefined}>
          + Add a client
        </Link>
        <Link className="btn small ghost wide-2" to="/?new=1" aria-current={adding === 'job' ? 'page' : undefined}>
          New job for a client
        </Link>
      </div>
      <div className="rail-tools">
        <label className="sr-only" htmlFor="rail-search">
          Search accounts and jobs
        </label>
        <input
          id="rail-search"
          type="search"
          className="search"
          placeholder="Search company, name, email, job"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </div>
      <div className="rail-list" ref={listRef} onKeyDown={onKeyDown}>
        {error !== null && (
          <div className="rail-note bad" role="alert">
            {error}{' '}
            <button type="button" className="linklike" onClick={onRetry}>
              Try again
            </button>
          </div>
        )}
        {(jobs === null || accounts === null) && error === null && <p className="rail-note">Loading…</p>}
        <section className="rail-group" aria-labelledby="rg-waiting">
          <h3 id="rg-waiting">
            Waiting for approval <span className={`count${groups.waiting.length > 0 ? ' hot' : ''}`}>{groups.waiting.length}</span>
          </h3>
          {accounts !== null && groups.waiting.length === 0 && <p className="rail-note">Nobody is waiting.</p>}
          <ul>{groups.waiting.map(accountItem)}</ul>
        </section>
        {groups.invited.length > 0 && (
          <section className="rail-group" aria-labelledby="rg-invited">
            <h3 id="rg-invited">
              Invited, not joined yet <span className="count">{groups.invited.length}</span>
            </h3>
            <ul>{groups.invited.map(accountItem)}</ul>
          </section>
        )}
        <section className="rail-group" aria-labelledby="rg-jobs">
          <h3 id="rg-jobs">
            All jobs <span className="count">{shownJobs.length}</span>
          </h3>
          {jobs !== null && shownJobs.length === 0 && <p className="rail-note">No jobs{query === '' ? ' yet' : ' match'}.</p>}
          <ul>
            {shownJobs.map((j) => (
              <RailItem
                key={j.id}
                to={`/${addressSearch({ kind: 'job', jobId: j.id, thread: null })}`}
                selected={j.id === selectedJobId}
                highlight={highlights.has(j.id)}
                tabbable={j.id === tabbableId}
              >
                {j.access !== 'vendor' && <OwnerRow j={j} now={now} />}
              </RailItem>
            ))}
          </ul>
        </section>
        <section className="rail-group" aria-labelledby="rg-accounts">
          <h3 id="rg-accounts">
            Shops and clients <span className="count">{groups.others.length}</span>
          </h3>
          {accounts !== null && groups.others.length === 0 && <p className="rail-note">Nobody has joined yet.</p>}
          <ul>{groups.others.map(accountItem)}</ul>
        </section>
      </div>
    </div>
  );
}
