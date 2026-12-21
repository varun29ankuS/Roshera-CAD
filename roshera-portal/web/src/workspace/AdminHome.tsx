import { useCallback, useEffect, useRef, useState } from 'react';
import { Link } from 'react-router';
import { api, errorMessage } from '../api';
import { CopyField } from '../components/CopyField';
import { Button, Loading, Notice } from '../components/ui';
import { JOB_STATUS } from '../lib/status';
import { activityLine, addressSearch, firstName, formatHours, gettingStarted, relativeTime, sortByActivity } from '../lib/workspace';
import { useAccount, useSession } from '../session';
import type { AdminOverview, JobListItem, JobStatus, PeopleCount, UserListItem } from '../types';
import { useNow } from './parts';

const STATUS_ORDER: JobStatus[] = ['draft', 'open', 'awarded', 'in_production', 'delivered', 'closed', 'cancelled'];

/**
 * The admin's home (the pane when nothing is selected): getting the experiment started, its live
 * figures from the server's rows, the sign-up links to pass on, and the latest activity. Every
 * live event refreshes it.
 */
export function AdminHome({ jobs, accounts }: { jobs: JobListItem[] | null; accounts: UserListItem[] | null }) {
  const me = useAccount();
  const { subscribe } = useSession();
  const now = useNow();
  const [data, setData] = useState<AdminOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);

  const load = useCallback(() => {
    const mine = ++seq.current;
    api
      .get<AdminOverview>('/api/admin/overview')
      .then((o) => {
        if (mine !== seq.current) return;
        setData(o);
        setError(null);
      })
      .catch((err: unknown) => {
        if (mine === seq.current) setError(errorMessage(err));
      });
  }, []);

  useEffect(load, [load]);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const off = subscribe((e) => {
      if (e.kind === 'account') return;
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(load, 250);
    });
    return () => {
      off();
      if (timer !== null) clearTimeout(timer);
    };
  }, [subscribe, load]);

  if (data === null) {
    return (
      <div className="pane-in">
        {error !== null ? (
          <Notice tone="bad">
            {error}{' '}
            <button type="button" className="linklike" onClick={load}>
              Try again
            </button>
          </Notice>
        ) : (
          <Loading what="the portal's figures" />
        )}
      </div>
    );
  }

  const { steps, next } = gettingStarted(data);
  const waiting = (accounts ?? []).filter((u) => u.status === 'pending').sort((a, b) => a.createdAt.localeCompare(b.createdAt));
  const openJobs = sortByActivity((jobs ?? []).filter((j) => j.access !== 'vendor' && j.status === 'open'));
  const toAward = openJobs.find((j) => j.access !== 'vendor' && j.quoteCount > 0) ?? openJobs[0];

  const nextLine =
    waiting.length > 0
      ? `${waiting.length === 1 ? 'One account is' : `${waiting.length} accounts are`} waiting for your approval.`
      : next === 0
        ? 'Start by adding the machine shops you work with.'
        : next === 1
          ? 'Now add your clients.'
          : next === 2
            ? 'Post a job for one of your clients and send it to shops, or ask a client to post one.'
            : next === 3
              ? 'Jobs are out with the shops. When quotes come in, the client compares them and awards one.'
              : 'Here is how the portal is doing.';

  const stepAction = (i: number) => {
    switch (i) {
      case 0:
        return (
          <Link className="btn small" to={`/${addressSearch({ kind: 'add', as: 'vendor' })}`}>
            Add a shop
          </Link>
        );
      case 1:
        return (
          <Link className="btn small" to={`/${addressSearch({ kind: 'add', as: 'client' })}`}>
            Add a client
          </Link>
        );
      case 2:
        return (
          <Link className="btn small" to="/?new=1">
            New job for a client
          </Link>
        );
      default:
        return toAward !== undefined ? (
          <Link className="btn small ghost" to={`/${addressSearch({ kind: 'job', jobId: toAward.id, thread: null })}`}>
            Open {toAward.title}
          </Link>
        ) : null;
    }
  };

  return (
    <div className="pane-in home">
      <header className="home-head">
        <p className="eyebrow">Portal admin</p>
        <h1 tabIndex={-1}>Welcome, {firstName(me.fullName) || me.fullName}</h1>
        <p className="lede">{nextLine}</p>
        <div className="home-actions">
          {waiting.length > 0 && waiting[0] !== undefined && (
            <Link className="btn" to={`/${addressSearch({ kind: 'account', accountId: waiting[0].id })}`}>
              Review {waiting[0].company}
            </Link>
          )}
          <Link className={`btn${waiting.length > 0 ? ' ghost' : ''}`} to={`/${addressSearch({ kind: 'add', as: 'vendor' })}`}>
            + Add a shop
          </Link>
          <Link className={`btn${waiting.length > 0 ? ' ghost' : ''}`} to={`/${addressSearch({ kind: 'add', as: 'client' })}`}>
            + Add a client
          </Link>
          <Link className="btn ghost" to="/?new=1">
            New job for a client
          </Link>
        </div>
      </header>

      {next !== null && (
        <section className="card start" aria-labelledby="start-h">
          <div className="card-head">
            <h2 id="start-h">Getting started</h2>
            <span className="count">
              {steps.filter((s) => s.done).length} of {steps.length} done
            </span>
          </div>
          <ol className="start-steps">
            {steps.map((s, i) => (
              <li key={s.title} className={s.done ? 'done' : i === next ? 'now' : ''} aria-current={i === next ? 'step' : undefined}>
                <span className="tick" aria-hidden="true">
                  {s.done ? '✓' : i + 1}
                </span>
                <span className="start-text">
                  <b>{s.title}</b>
                  <span className="muted small">
                    {s.done ? '' : <span className="sr-only">Not done: </span>}
                    {s.detail}
                  </span>
                </span>
                {i === next && <span className="start-act">{stepAction(i)}</span>}
              </li>
            ))}
          </ol>
        </section>
      )}

      <section aria-labelledby="figs-h" className="figs-wrap">
        <div className="section-head">
          <h2 id="figs-h">The experiment</h2>
          <span className="muted small">Counted from the portal's records, live.</span>
        </div>
        <div className="figs">
          <People title="Shops" counts={data.shops} />
          <People title="Clients" counts={data.clients} />
          <div className="fig">
            <span className="fig-k">Quotes, last 7 days</span>
            <span className="fig-v num">{data.quotesLast7Days}</span>
            <span className="fig-s">one per shop per job</span>
          </div>
          <div className="fig">
            <span className="fig-k">Sent to first quote</span>
            <span className="fig-v num">{data.medianHoursToFirstQuote === null ? '–' : formatHours(data.medianHoursToFirstQuote)}</span>
            <span className="fig-s">
              {data.jobsWithAQuote === 0 ? 'no quotes yet' : `median over ${data.jobsWithAQuote} ${data.jobsWithAQuote === 1 ? 'job' : 'jobs'}`}
            </span>
          </div>
          <div className="fig">
            <span className="fig-k">Jobs awarded</span>
            <span className="fig-v num">{data.jobs.awarded}</span>
            <span className="fig-s">
              of {data.jobs.sent} sent to shops
            </span>
          </div>
        </div>
        <div className="card jobs-fig">
          <div className="card-head">
            <h3>Jobs by status</h3>
            <span className="count">{data.jobs.total} in all</span>
          </div>
          {data.jobs.total === 0 ? (
            <p className="muted small">No jobs yet.</p>
          ) : (
            <>
              <div className="statusbar" aria-hidden="true">
                {STATUS_ORDER.filter((s) => data.jobs.byStatus[s] > 0).map((s) => (
                  <i key={s} className={`sb-${s}`} style={{ flexGrow: data.jobs.byStatus[s] }} />
                ))}
              </div>
              <ul className="status-legend">
                {STATUS_ORDER.map((s) => (
                  <li key={s} className={data.jobs.byStatus[s] === 0 ? 'zero' : ''}>
                    <i className={`sb-${s}`} aria-hidden="true" />
                    {JOB_STATUS[s].label} <b className="num">{data.jobs.byStatus[s]}</b>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      </section>

      <div className="home-cols">
        <section className="card" aria-labelledby="act-h">
          <div className="card-head">
            <h2 id="act-h">Recent activity</h2>
          </div>
          {data.activity.length === 0 ? (
            <p className="muted small">Nothing yet. Sign-ups, invitations, jobs, quotes and awards appear here as they happen.</p>
          ) : (
            <ul className="activity">
              {data.activity.map((a, i) => {
                const line = activityLine(a);
                return (
                  <li key={`${a.kind}-${a.at}-${i}`} className={`act-${a.kind}`}>
                    <i aria-hidden="true" />
                    <Link to={`/${line.to}`}>{line.text}</Link>
                    <time dateTime={a.at}>{relativeTime(a.at, now)}</time>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
        <section className="card" aria-labelledby="links-h">
          <div className="card-head">
            <h2 id="links-h">Sign-up links</h2>
          </div>
          <p className="muted small">For people you would rather not type in yourself. Everyone who signs up waits for your approval.</p>
          <CopyField label="Shops sign up here" value={data.signupLinks.vendor} />
          <CopyField label="Clients sign up here" value={data.signupLinks.client} />
          <div className="btn-row">
            <Button variant="ghost" className="small" onClick={load}>
              Refresh figures
            </Button>
          </div>
        </section>
      </div>
    </div>
  );
}

function People({ title, counts }: { title: string; counts: PeopleCount }) {
  return (
    <div className="fig">
      <span className="fig-k">{title}</span>
      <span className="fig-v num">
        {counts.joined}
        <small> joined</small>
      </span>
      <span className="fig-s">
        {counts.invited} invited, not joined{counts.waiting > 0 ? ` · ${counts.waiting} waiting` : ''}
      </span>
    </div>
  );
}
