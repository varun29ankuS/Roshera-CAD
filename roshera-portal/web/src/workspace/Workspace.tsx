import { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { api, errorMessage } from '../api';
import { TopBar } from '../components/Layout';
import {
  addressSearch,
  allowedSelection,
  diffRail,
  firstName,
  newWaitingAccounts,
  parseAddress,
  type Selection,
} from '../lib/workspace';
import { useAccount, useSession } from '../session';
import type { Account, JobListItem, JobView, UserListItem } from '../types';
import { AccountPane } from './AccountPane';
import { AddPersonPane } from './AddPersonPane';
import { AdminHome } from './AdminHome';
import { JobPane } from './JobPane';
import { NewJobPane } from './NewJobPane';
import { AdminRail, JobRail } from './Rail';
import { SettingsDrawer } from './SettingsDrawer';
import { Toasts, useToasts, type Toast } from './Toasts';

/** How a fresh copy of the rail is taken: after a live event (announce what arrived), after one's own action (highlight only), or silently. */
type RailMode = 'live' | 'own' | 'quiet';

const PHONE = '(max-width: 860px)';
const LIVE_DEBOUNCE_MS = 150;

/**
 * The one screen a signed-in person works in: their jobs (or, for the admin, accounts and jobs) on
 * the left, the selected one on the right. What is selected lives in the address (?job=, &thread=,
 * ?new=1, ?account=, ?settings=1), so back, refresh and links in mails work. Live events refresh the
 * rail and the open pane in place.
 */
export function Workspace() {
  const account = useAccount();
  const role = account.role;
  const { subscribe } = useSession();
  const location = useLocation();
  const navigate = useNavigate();
  const address = parseAddress(location.search);
  const selection = allowedSelection(address.selection, role);
  const selectionKey = addressSearch(selection);

  const go = useCallback(
    (sel: Selection, opts: { replace?: boolean; settings?: boolean } = {}) => {
      navigate({ pathname: '/', search: addressSearch(sel, opts.settings ?? false) }, { replace: opts.replace ?? false });
    },
    [navigate],
  );

  // ── The rail's data ──
  const [jobs, setJobs] = useState<JobListItem[] | null>(null);
  const [accounts, setAccounts] = useState<UserListItem[] | null>(null);
  const [railError, setRailError] = useState<string | null>(null);
  const [highlights, setHighlights] = useState<Set<string>>(() => new Set());
  const jobsRef = useRef<JobListItem[] | null>(null);
  const accountsRef = useRef<UserListItem[] | null>(null);
  const openRef = useRef<Selection>(selection);
  openRef.current = selection;
  const seq = useRef(0);
  const { toasts, push, dismiss } = useToasts();
  const highlightTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const loadRail = useCallback(
    async (mode: RailMode) => {
      const mine = ++seq.current;
      try {
        const [list, users] = await Promise.all([
          api.get<JobListItem[]>('/api/jobs'),
          role === 'admin' ? api.get<UserListItem[]>('/api/admin/users') : Promise.resolve(null),
        ]);
        if (mine !== seq.current) return; // a newer copy is on its way
        const prevJobs = jobsRef.current;
        const prevUsers = accountsRef.current;
        jobsRef.current = list;
        setJobs(list);
        if (users !== null) {
          accountsRef.current = users;
          setAccounts(users);
        }
        setRailError(null);
        if (mode === 'quiet' || prevJobs === null) return;
        const open = openRef.current;
        const { arrived, notices } = diffRail(prevJobs, list, open.kind === 'job' ? open.jobId : null);
        const fresh = users !== null && prevUsers !== null ? newWaitingAccounts(prevUsers, users) : [];
        if (mode === 'live') {
          for (const n of notices) push(n.text, addressSearch({ kind: 'job', jobId: n.jobId, thread: null }));
          for (const u of fresh) push(`Waiting for approval: ${u.company}`, addressSearch({ kind: 'account', accountId: u.id }));
        }
        const lit = [...arrived, ...fresh.map((u) => u.id)];
        if (lit.length > 0) {
          setHighlights(new Set(lit));
          if (highlightTimer.current !== null) clearTimeout(highlightTimer.current);
          highlightTimer.current = setTimeout(() => setHighlights(new Set()), 2600);
        }
      } catch (err) {
        if (mine === seq.current) setRailError(errorMessage(err));
      }
    },
    [role, push],
  );

  useEffect(() => {
    void loadRail('quiet');
  }, [loadRail]);

  // Every event this person may receive refreshes the rail; the open pane refreshes itself.
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const off = subscribe((e) => {
      if (e.kind === 'account') return;
      if (timer !== null) clearTimeout(timer);
      const mode: RailMode = e.kind === 'resync' ? 'quiet' : 'live';
      timer = setTimeout(() => void loadRail(mode), LIVE_DEBOUNCE_MS);
    });
    return () => {
      off();
      if (timer !== null) clearTimeout(timer);
    };
  }, [subscribe, loadRail]);

  useEffect(
    () => () => {
      if (highlightTimer.current !== null) clearTimeout(highlightTimer.current);
    },
    [],
  );

  // ── Selection changes: start the pane at the top; on a phone, move focus into it ──
  const paneRef = useRef<HTMLElement>(null);
  const firstSelection = useRef(true);
  useEffect(() => {
    paneRef.current?.scrollTo({ top: 0 });
    if (firstSelection.current) {
      firstSelection.current = false;
      return;
    }
    if (window.matchMedia(PHONE).matches) {
      // On a phone the page itself scrolls: start the newly shown pane (or the list) at the top.
      window.scrollTo({ top: 0 });
      paneRef.current?.focus({ preventScroll: true });
    }
  }, [selectionKey]);

  // The tab's title follows the selected job.
  const selectedTitle =
    selection.kind === 'job'
      ? jobs?.find((j) => j.id === selection.jobId)?.title
      : selection.kind === 'new'
        ? 'New job'
        : selection.kind === 'add'
          ? selection.as === 'vendor'
            ? 'Add a shop'
            : 'Add a client'
          : undefined;
  useEffect(() => {
    document.title = selectedTitle !== undefined ? `${selectedTitle} – Roshera parts` : 'Roshera parts portal';
  }, [selectedTitle]);

  // ── Settings drawer ──
  const openedSettingsHere = useRef(false);
  const openSettings = () => {
    openedSettingsHere.current = true;
    go(selection, { settings: true });
  };
  const closeSettings = () => {
    if (openedSettingsHere.current) {
      openedSettingsHere.current = false;
      navigate(-1);
    } else {
      go(selection, { replace: true });
    }
  };

  const onLoaded = useCallback(
    (view: JobView) => {
      // A shop opening a new request marks it opened on the server; show that in the rail.
      if (view.access === 'vendor' && jobsRef.current?.find((j) => j.id === view.job.id && j.access === 'vendor' && j.myStatus === 'invited')) {
        void loadRail('quiet');
      }
    },
    [loadRail],
  );
  const onChanged = useCallback(() => void loadRail('own'), [loadRail]);
  const back = useCallback(() => go({ kind: 'none' }), [go]);

  const openToast = (t: Toast) => {
    dismiss(t.id);
    navigate({ pathname: '/', search: t.to });
  };

  // On a phone the list usually stands alone until something is chosen; the admin's home and a
  // newcomer's first steps are shown above it instead, so they are the first thing seen.
  const showHome = selection.kind === 'none' && (role === 'admin' || (jobs !== null && jobs.length === 0));

  let pane;
  switch (selection.kind) {
    case 'job':
      pane = (
        <JobPane
          key={selection.jobId}
          jobId={selection.jobId}
          thread={selection.thread}
          onThread={(vendorId) => go({ kind: 'job', jobId: selection.jobId, thread: vendorId }, { replace: true })}
          onChanged={onChanged}
          onLoaded={onLoaded}
          onBack={back}
        />
      );
      break;
    case 'new':
      pane = (
        <NewJobPane
          onCreated={(id) => {
            go({ kind: 'job', jobId: id, thread: null }, { replace: true });
            void loadRail('own');
          }}
          onCancel={back}
          {...(role === 'admin'
            ? {
                forClient: {
                  clients: accounts === null ? null : accounts.filter((u) => u.role === 'client' && u.status === 'approved'),
                  initial: new URLSearchParams(location.search).get('for'),
                },
              }
            : {})}
        />
      );
      break;
    case 'add':
      pane = <AddPersonPane as={selection.as} onAdded={() => void loadRail('own')} onBack={back} />;
      break;
    case 'account':
      pane = <AccountPane key={selection.accountId} accountId={selection.accountId} onChanged={() => void loadRail('quiet')} onBack={back} />;
      break;
    case 'none':
      pane = role === 'admin' ? <AdminHome jobs={jobs} accounts={accounts} /> : <Overview account={account} jobs={jobs} onSettings={openSettings} />;
      break;
  }

  return (
    <div className="app">
      <TopBar onSettings={openSettings} settingsOpen={address.settings} />
      <div className={`ws${selection.kind !== 'none' ? ' has-sel' : ''}${showHome ? ' show-home' : ''}`}>
        <nav className="rail" aria-label={role === 'admin' ? 'Accounts and jobs' : role === 'vendor' ? 'Requests' : 'Jobs'}>
          {role === 'admin' ? (
            <AdminRail
              jobs={jobs}
              accounts={accounts}
              error={railError}
              selectedJobId={selection.kind === 'job' ? selection.jobId : null}
              selectedAccountId={selection.kind === 'account' ? selection.accountId : null}
              adding={selection.kind === 'add' ? selection.as : selection.kind === 'new' ? 'job' : null}
              highlights={highlights}
              onRetry={() => void loadRail('quiet')}
            />
          ) : (
            <JobRail
              role={role}
              jobs={jobs}
              error={railError}
              selectedJobId={selection.kind === 'job' ? selection.jobId : null}
              highlights={highlights}
              newSelected={selection.kind === 'new'}
              onRetry={() => void loadRail('quiet')}
            />
          )}
        </nav>
        <main id="main" className="pane" ref={paneRef} tabIndex={-1}>
          {pane}
        </main>
      </div>
      <Toasts toasts={toasts} onOpen={openToast} onDismiss={dismiss} />
      {address.settings && <SettingsDrawer onClose={closeSettings} />}
    </div>
  );
}

const n = (count: number, one: string, many: string): string => `${count} ${count === 1 ? one : many}`;

/** What a shop's profile still lacks for clients to choose it. */
function missingProfile(account: Account): string[] {
  const v = account.vendor;
  const out: string[] = [];
  if (v === null || v.processes.length === 0) out.push('the processes you offer');
  if (v === null || v.materials.length === 0) out.push('the materials you work with');
  if (v === null || v.capabilityNote.trim().length < 20) out.push('your machines, sizes and tolerances');
  return out;
}

/**
 * The pane when nothing is selected, for a client or a shop: a greeting by name and the one next
 * thing to do, from the person's own data. Someone new (no jobs yet) gets a first-steps card.
 */
function Overview({ account, jobs, onSettings }: { account: Account; jobs: JobListItem[] | null; onSettings(): void }) {
  if (jobs === null) return null;
  const name = firstName(account.fullName) || account.fullName;
  if (account.role === 'client') {
    if (jobs.length === 0) {
      return (
        <div className="pane-in">
          <section className="first-card" aria-labelledby="first-h">
            <p className="eyebrow">Welcome, {name}</p>
            <h1 id="first-h">Start your first job</h1>
            <p className="lede">Describe the part, add its files, and choose the shops to send it to. Their quotes come back here, side by side.</p>
            <div className="first-grid">
              <div>
                <h2>Have these ready</h2>
                <ul className="ticks">
                  <li>
                    <b>The 3D model</b> as STEP (.step, .stp) or IGES; STL if that is all you have
                  </li>
                  <li>
                    <b>The drawing</b> as PDF, DXF or DWG, with tolerances and finish
                  </li>
                  <li>
                    <b>Material, quantity</b> and the date you need the parts by
                  </li>
                </ul>
              </div>
              <div>
                <h2>Then</h2>
                <ol className="mini-steps">
                  <li>Shops approved by Roshera quote on it</li>
                  <li>You compare price and lead time</li>
                  <li>You award one, and talk to each shop directly</li>
                </ol>
              </div>
            </div>
            <Link className="btn" to="/?new=1">
              Start your first job
            </Link>
            <p className="muted small">Up to 100 MB a file. Only the shops you choose see the job and its files.</p>
          </section>
        </div>
      );
    }
    const owner = jobs.filter((j) => j.access !== 'vendor');
    const quoting = owner.filter((j) => j.status === 'open');
    const quotes = quoting.reduce((s, j) => s + j.quoteCount, 0);
    const unread = owner.reduce((s, j) => s + j.unread, 0);
    const drafts = owner.filter((j) => j.status === 'draft').length;
    const lines = [
      quoting.length > 0 ? `${n(quotes, 'quote', 'quotes')} in on ${n(quoting.length, 'job', 'jobs')} out for quotes.` : null,
      unread > 0 ? `${n(unread, 'unread message', 'unread messages')}.` : null,
      drafts > 0 ? `${n(drafts, 'draft', 'drafts')} not sent to shops yet.` : null,
    ].filter((l): l is string => l !== null);
    return (
      <div className="pane-in">
        <div className="empty-pane">
          <p className="eyebrow">Welcome back, {name}</p>
          <h1>Choose a job</h1>
          {lines.length > 0 ? (
            <ul className="glance">
              {lines.map((l) => (
                <li key={l}>{l}</li>
              ))}
            </ul>
          ) : (
            <p>Nothing is waiting on you.</p>
          )}
          <Link className="btn ghost" to="/?new=1">
            Start a new job
          </Link>
        </div>
      </div>
    );
  }
  if (jobs.length === 0) {
    const missing = missingProfile(account);
    return (
      <div className="pane-in">
        <section className="first-card" aria-labelledby="first-h">
          <p className="eyebrow">Welcome, {name}</p>
          <h1 id="first-h">No requests yet</h1>
          <p className="lede">
            When a client sends you a job it appears here at once, with the 3D file and the drawing, and you get an email. You quote once and talk to the client directly.
          </p>
          {missing.length > 0 ? (
            <>
              <h2>Meanwhile, complete your profile</h2>
              <p className="muted small">Clients choose shops by what they can make. Yours still needs:</p>
              <ul className="ticks todo">
                {missing.map((m) => (
                  <li key={m}>{m}</li>
                ))}
              </ul>
            </>
          ) : (
            <p className="muted small">Your profile is complete: processes, materials and capabilities. Keep it current as your machines change.</p>
          )}
          <button type="button" className={`btn${missing.length > 0 ? '' : ' ghost'}`} onClick={onSettings}>
            {missing.length > 0 ? 'Complete your profile' : 'Open your profile'}
          </button>
        </section>
      </div>
    );
  }
  const fresh = jobs.filter((j) => j.access === 'vendor' && j.myStatus === 'invited').length;
  const toQuote = jobs.filter((j) => j.access === 'vendor' && j.status === 'open' && (j.myStatus === 'invited' || j.myStatus === 'viewed')).length;
  const unread = jobs.reduce((s, j) => s + j.unread, 0);
  const lines = [
    fresh > 0 ? `${n(fresh, 'new request', 'new requests')} not opened yet.` : null,
    toQuote > 0 ? `${n(toQuote, 'request', 'requests')} waiting for your quote.` : null,
    unread > 0 ? `${n(unread, 'unread message', 'unread messages')}.` : null,
  ].filter((l): l is string => l !== null);
  return (
    <div className="pane-in">
      <div className="empty-pane">
        <p className="eyebrow">Welcome back, {name}</p>
        <h1>Choose a request</h1>
        {lines.length > 0 ? (
          <ul className="glance">
            {lines.map((l) => (
              <li key={l}>{l}</li>
            ))}
          </ul>
        ) : (
          <p>Nothing is waiting on you.</p>
        )}
      </div>
    </div>
  );
}
