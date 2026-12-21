import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { api, ApiError, errorMessage } from '../api';
import { ConfirmButton } from '../components/ConfirmButton';
import { FileDrop } from '../components/files';
import { JobFields, jobPayload } from '../components/JobFields';
import { Thread } from '../components/Thread';
import { Badge, Button, Loading, Notice, Select, TextArea, TextInput, Unread } from '../components/ui';
import {
  bestOf,
  currentQuotes,
  formatDate,
  formatMoney,
  formatValidUntil,
  isExpired,
  priceMinor,
  QUOTE_STATUS,
  VENDOR_STATUS,
  vendorHeaderBadges,
} from '../lib/status';
import {
  CURRENCIES,
  hasErrors,
  PROCESS_LABELS,
  PROCESSES,
  todayUtc,
  validateJob,
  validateQuote,
  type Errors,
  type JobForm,
  type QuoteForm,
} from '../lib/validation';
import { aboveLowest } from '../lib/workspace';
import { useAccount, useLiveRefresh } from '../session';
import type { DirectoryVendor, JobView, OwnerJobView, Process, QuoteView, VendorJobView } from '../types';
import { BackToRail, FileRows, StepLine, useArrivals } from './parts';

interface PaneProps {
  jobId: string;
  /** The conversation open in the pane (client and admin: one per shop). */
  thread: string | null;
  onThread(vendorId: string): void;
  /** Something on the job changed through this pane; the rail should catch up. */
  onChanged(): void;
  onLoaded(view: JobView): void;
  onBack(): void;
}

/** One job, in the workspace's right pane: the client's, the shop's or the admin's view of it. */
export function JobPane({ jobId, thread, onThread, onChanged, onLoaded, onBack }: PaneProps) {
  const [view, setView] = useState<JobView | null>(null);
  const [error, setError] = useState<{ status: number; message: string } | null>(null);
  const onLoadedRef = useRef(onLoaded);
  onLoadedRef.current = onLoaded;

  const load = useCallback(() => {
    api
      .get<JobView>(`/api/jobs/${jobId}`)
      .then((v) => {
        setView(v);
        setError(null);
        onLoadedRef.current(v);
      })
      .catch((err: unknown) => setError({ status: err instanceof ApiError ? err.status : 0, message: errorMessage(err) }));
  }, [jobId]);
  useEffect(load, [load]);
  useLiveRefresh(jobId, load);

  const reload = useCallback(() => {
    load();
    onChanged();
  }, [load, onChanged]);

  if (error !== null && view === null) {
    return (
      <div className="pane-in">
        <BackToRail onBack={onBack} />
        <div className="empty-pane">
          <h1>{error.status === 404 ? 'Job not found' : 'Could not load this job'}</h1>
          <p>{error.status === 404 ? 'It does not exist, or it was not shared with you.' : error.message}</p>
          {error.status !== 404 && (
            <Button variant="ghost" onClick={load}>
              Try again
            </Button>
          )}
        </div>
      </div>
    );
  }
  if (view === null) {
    return (
      <div className="pane-in">
        <Loading what="the job" />
      </div>
    );
  }
  return view.access === 'vendor' ? (
    <VendorJob view={view} reload={reload} onBack={onBack} />
  ) : (
    <OwnerJob view={view} reload={reload} thread={thread} onThread={onThread} onBack={onBack} />
  );
}

function useAction(reload: () => void) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback(
    async (fn: () => Promise<unknown>) => {
      setBusy(true);
      setError(null);
      try {
        await fn();
        reload();
      } catch (err) {
        setError(errorMessage(err));
      } finally {
        setBusy(false);
      }
    },
    [reload],
  );
  return { busy, error, run };
}

/** The job's facts, in the header. */
function Facts({ job, extra }: { job: OwnerJobView['job'] | VendorJobView['job']; extra?: Array<[string, string]> }) {
  return (
    <dl className="facts">
      <div>
        <dt>Material</dt>
        <dd>{job.material}</dd>
      </div>
      <div>
        <dt>Quantity</dt>
        <dd className="num">{job.quantity}</dd>
      </div>
      <div>
        <dt>Needed by</dt>
        <dd>{job.neededBy === null ? 'Not set' : formatDate(job.neededBy)}</dd>
      </div>
      {extra?.map(([k, v]) => (
        <div key={k}>
          <dt>{k}</dt>
          <dd>{v}</dd>
        </div>
      ))}
    </dl>
  );
}

function Notes({ notes }: { notes: string }) {
  return notes === '' ? <p className="muted small">No notes.</p> : <p className="pre notes">{notes}</p>;
}

// ── The client's (and admin's) view ──────────────────────────────────────────

function OwnerJob({
  view,
  reload,
  thread,
  onThread,
  onBack,
}: {
  view: OwnerJobView;
  reload(): void;
  thread: string | null;
  onThread(vendorId: string): void;
  onBack(): void;
}) {
  const { job, actions } = view;
  const readOnly = view.access === 'admin';
  const can = (a: OwnerJobView['actions'][number]) => actions.includes(a);
  const action = useAction(reload);
  const [editing, setEditing] = useState(false);
  const vendorName = useMemo(() => new Map(view.vendors.map((v) => [v.id, v.company])), [view.vendors]);
  // The address names the open conversation; otherwise the first one with unread messages, else the first.
  const selected =
    thread !== null && vendorName.has(thread) ? thread : (view.vendors.find((v) => v.unread > 0)?.id ?? view.vendors[0]?.id ?? null);
  const isDraft = job.status === 'draft';
  const live = currentQuotes(view.quotes).filter((q) => q.status === 'submitted' || q.status === 'accepted');
  const awardedTo = job.awardedVendorId === null ? null : (vendorName.get(job.awardedVendorId) ?? 'a shop');

  const files = (
    <section className="card" aria-labelledby="files-h">
      <div className="card-head">
        <h2 id="files-h">Files</h2>
        <span className="count">{view.files.length}</span>
      </div>
      <FileRows
        files={view.files}
        onDelete={can('delete_file') ? (f) => void action.run(() => api.del(`/api/jobs/${job.id}/files/${f.id}`)) : undefined}
      />
      {can('upload') && <FileDrop uploadPath={`/api/jobs/${job.id}/files`} onUploaded={reload} />}
    </section>
  );

  return (
    <article className="pane-in" aria-labelledby="job-h">
      <BackToRail onBack={onBack} />
      <header className="job-head">
        <p className="eyebrow">
          {job.postedByRoshera && <span className="chip blue by-roshera">{readOnly ? `Posted by Roshera for ${view.client.company}` : 'Posted by Roshera for you'}</span>}
          {ownerEyebrow(view)}
        </p>
        <div className="title-row">
          <h1 id="job-h" tabIndex={-1}>
            {job.title}
          </h1>
          <div className="head-actions">
            {can('close') && (
              <ConfirmButton
                label="Parts received: close job"
                confirmLabel="Close this job"
                onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'closed' }))}
                busy={action.busy}
              />
            )}
            {can('cancel') && (
              <ConfirmButton
                variant="ghost"
                label="Cancel job"
                confirmLabel="Cancel this job for every shop"
                onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'cancelled' }))}
                busy={action.busy}
              />
            )}
          </div>
        </div>
        <Facts job={job} extra={awardedTo !== null ? [['Awarded to', awardedTo]] : undefined} />
        <StepLine status={job.status} currentQuotes={live.length} />
      </header>
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}

      {/* The side column starts with a "checks" area (see .job-body in styles.css), kept for the kernel's
          checks on each upload; nothing is placed there yet, so it takes no space. */}
      <div className="job-body">
        <div className="job-main">
          {editing && (
            <section className="card edit-card" aria-labelledby="edit-h">
              <div className="card-head">
                <h2 id="edit-h">Edit job</h2>
              </div>
              <EditJob
                view={view}
                done={(saved) => {
                  setEditing(false);
                  if (saved) reload();
                }}
              />
            </section>
          )}
          {isDraft && files}
          {can('send') && <ShopPicker key={job.status} view={view} reload={reload} />}
          {!isDraft && (
            <section className="card" aria-labelledby="quotes-h">
              <div className="card-head">
                <h2 id="quotes-h">Quotes</h2>
                <span className="count">{currentQuotes(view.quotes).length}</span>
              </div>
              <QuoteComparison view={view} vendorName={vendorName} reload={reload} />
            </section>
          )}
          {!isDraft && selected !== null && (
            <section className="card convo" aria-labelledby="threads-h">
              <div className="card-head">
                <h2 id="threads-h">Conversations</h2>
              </div>
              <div className="tabs" role="tablist" aria-label="One conversation per shop">
                {view.vendors.map((v) => (
                  <button
                    key={v.id}
                    type="button"
                    role="tab"
                    id={`tab-${v.id}`}
                    aria-selected={v.id === selected}
                    aria-controls="thread-panel"
                    tabIndex={v.id === selected ? 0 : -1}
                    className={v.id === selected ? 'on' : ''}
                    onClick={() => onThread(v.id)}
                    onKeyDown={(e) => {
                      const i = view.vendors.findIndex((x) => x.id === v.id);
                      const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
                      const next = view.vendors[(i + d + view.vendors.length) % view.vendors.length];
                      if (d !== 0 && next !== undefined) {
                        e.preventDefault();
                        onThread(next.id);
                        document.getElementById(`tab-${next.id}`)?.focus();
                      }
                    }}
                  >
                    {v.company}
                    {v.unread > 0 && v.id !== selected && <i className="dot" aria-label={`${v.unread} unread`} />}
                  </button>
                ))}
              </div>
              <div id="thread-panel" role="tabpanel" aria-labelledby={`tab-${selected}`}>
                <Thread
                  key={selected}
                  jobId={job.id}
                  vendorId={selected}
                  canWrite={!readOnly}
                  title={`Conversation with ${vendorName.get(selected) ?? 'the shop'}`}
                  onRead={reload}
                />
              </div>
            </section>
          )}
        </div>

        <aside className="job-side" aria-label="Job details">
          {!isDraft && files}
          <section className="card" aria-labelledby="shops-h">
            <div className="card-head">
              <h2 id="shops-h">Shops</h2>
              <span className="count">{view.vendors.length}</span>
            </div>
            {view.vendors.length === 0 ? (
              <p className="muted small">Not sent to any shop yet.</p>
            ) : (
              <ul className="shops">
                {view.vendors.map((v) => (
                  <li key={v.id}>
                    <button type="button" className="shop" onClick={() => onThread(v.id)} disabled={isDraft} aria-label={`Open the conversation with ${v.company}`}>
                      <b>{v.company}</b>
                      <span className="muted small">
                        {v.fullName}
                        {v.city !== '' ? `, ${v.city}` : ''}
                      </span>
                    </button>
                    <span className="shop-state">
                      <span className={`chip ${VENDOR_STATUS[v.status].tone}`}>{VENDOR_STATUS[v.status].label}</span>
                      <Unread count={v.unread} />
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </section>
          <section className="card" aria-labelledby="notes-h">
            <div className="card-head">
              <h2 id="notes-h">Notes for the shops</h2>
              {can('edit') && !editing && (
                <Button variant="ghost" className="small" onClick={() => setEditing(true)}>
                  Edit job
                </Button>
              )}
            </div>
            <Notes notes={job.notes} />
          </section>
        </aside>
      </div>
    </article>
  );
}

/** The line above the job's title: whose job it is and what to do next. */
function ownerEyebrow(view: OwnerJobView): string {
  const { job } = view;
  const isDraft = job.status === 'draft';
  if (view.access === 'admin') {
    if (!job.postedByRoshera) return `${view.client.company}, read-only`;
    if (isDraft) return 'Draft: add the files, then choose shops and send. The client awards.';
    return 'The client compares the quotes and awards; conversations are between the client and each shop.';
  }
  if (isDraft) return 'Draft: add files, then choose shops';
  return `Job for ${view.client.company}`;
}

function EditJob({ view, done }: { view: OwnerJobView; done(saved: boolean): void }) {
  const [form, setForm] = useState<JobForm>({
    title: view.job.title,
    material: view.job.material,
    quantity: String(view.job.quantity),
    neededBy: view.job.neededBy ?? '',
    notes: view.job.notes,
  });
  const [errors, setErrors] = useState<Errors>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    // An unchanged "needed by" may already be in the past; only a new date must be today or later.
    const found = validateJob(form, form.neededBy === view.job.neededBy ? '0000-00-00' : todayUtc());
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      await api.patch(`/api/jobs/${view.job.id}`, jobPayload(form));
      done(true);
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={(e) => void submit(e)} noValidate className="edit-job">
      <JobFields form={form} errors={errors} onChange={setForm} />
      {error !== null && <Notice tone="bad">{error}</Notice>}
      <div className="btn-row">
        <Button type="submit" busy={busy}>
          Save details
        </Button>
        <Button variant="ghost" onClick={() => done(false)}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

function ShopPicker({ view, reload }: { view: OwnerJobView; reload(): void }) {
  const isDraft = view.job.status === 'draft';
  const [process, setProcess] = useState<Process | ''>('');
  const [city, setCity] = useState('');
  const [shops, setShops] = useState<DirectoryVendor[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(isDraft);
  const already = new Set(view.vendors.map((v) => v.id));

  useEffect(() => {
    if (!open) return undefined;
    const q = new URLSearchParams();
    if (process !== '') q.set('process', process);
    if (city.trim() !== '') q.set('city', city.trim());
    const timer = setTimeout(() => {
      api
        .get<DirectoryVendor[]>(`/api/vendors?${q.toString()}`)
        .then((list) => {
          setShops(list);
          setError(null);
        })
        .catch((err: unknown) => setError(errorMessage(err)));
    }, 250);
    return () => clearTimeout(timer);
  }, [process, city, open]);

  async function send() {
    setBusy(true);
    setError(null);
    try {
      await api.post(`/api/jobs/${view.job.id}/send`, { vendorIds: [...chosen] });
      setChosen(new Set());
      setOpen(false);
      reload();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const toggle = (id: string) =>
    setChosen((s) => {
      const next = new Set(s);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  if (!open) {
    return (
      <div className="more-shops">
        <Button variant="ghost" className="small" onClick={() => setOpen(true)}>
          Send to more shops
        </Button>
      </div>
    );
  }

  return (
    <section className="card" aria-labelledby="pick-h">
      <div className="card-head">
        <h2 id="pick-h">{isDraft ? 'Choose shops and send' : 'Send to more shops'}</h2>
      </div>
      <p className="muted small">
        Only shops approved by Roshera are listed. Each shop sees the job and its files, and only its own conversation with{' '}
        {view.access === 'admin' ? view.client.company : 'you'}.
        {isDraft && view.files.length === 0 && ' Add the STEP file and drawing first, so shops can quote.'}
      </p>
      <div className="row filters">
        <Select label="Process" value={process} onChange={(e) => setProcess(e.target.value as Process | '')}>
          <option value="">Any process</option>
          {PROCESSES.map((p) => (
            <option key={p} value={p}>
              {PROCESS_LABELS[p]}
            </option>
          ))}
        </Select>
        <TextInput label="City" value={city} onChange={(e) => setCity(e.target.value)} />
      </div>
      {shops === null && error === null && <Loading what="shops" />}
      {shops !== null && shops.length === 0 && <p className="muted small">No approved shops match these filters.</p>}
      {shops !== null && shops.length > 0 && (
        <ul className="directory">
          {shops.map((s) => {
            const sent = already.has(s.id);
            return (
              <li key={s.id} className={chosen.has(s.id) ? 'on' : ''}>
                <label>
                  <input type="checkbox" disabled={sent} checked={sent || chosen.has(s.id)} onChange={() => toggle(s.id)} />
                  <span>
                    <span className="dir-name">
                      <b>{s.company}</b> <span className="muted">{s.city}</span>
                      {sent && <span className="chip neutral">Already sent</span>}
                    </span>
                    <span className="tags">
                      {s.processes.map((p) => (
                        <span key={p} className="tag">
                          {PROCESS_LABELS[p]}
                        </span>
                      ))}
                    </span>
                    {s.materials.length > 0 && <span className="muted small">{s.materials.join(', ')}</span>}
                    {s.capabilityNote !== '' && <span className="small pre">{s.capabilityNote}</span>}
                  </span>
                </label>
              </li>
            );
          })}
        </ul>
      )}
      {error !== null && <Notice tone="bad">{error}</Notice>}
      <div className="btn-row">
        <Button busy={busy} disabled={chosen.size === 0} onClick={() => void send()}>
          {chosen.size === 0 ? 'Choose at least one shop' : `Send to ${chosen.size} shop${chosen.size === 1 ? '' : 's'}`}
        </Button>
        {!isDraft && (
          <Button variant="ghost" onClick={() => setOpen(false)}>
            Close
          </Button>
        )}
      </div>
    </section>
  );
}

/**
 * Each shop's current offer side by side, cheapest first, with the lowest price and the shortest
 * lead time marked. A quote that arrives while the job is open slides into the row.
 */
function QuoteComparison({ view, vendorName, reload }: { view: OwnerJobView; vendorName: Map<string, string>; reload(): void }) {
  const quotes = currentQuotes(view.quotes);
  const { lowestPriceId, fastestId } = bestOf(quotes);
  const arrived = useArrivals(quotes.map((q) => q.id));
  const today = todayUtc();
  const action = useAction(reload);
  const canAccept = view.actions.includes('accept_quote');
  const lowest = quotes.find((q) => q.id === lowestPriceId);

  if (quotes.length === 0) {
    return <p className="muted small">No quotes yet. Shops are told by email; their quotes appear here the moment they send them.</p>;
  }
  return (
    <>
      <ul className="quotes">
        {quotes.map((q: QuoteView) => {
          const expired = q.status === 'submitted' && isExpired(q.validUntil, today);
          const name = vendorName.get(q.vendorId) ?? 'Shop';
          const above = lowest !== undefined && q.currency === lowest.currency ? aboveLowest(priceMinor(q.price), priceMinor(lowest.price)) : null;
          const cls = [
            'quote',
            q.id === lowestPriceId ? 'is-lowest' : '',
            q.id === fastestId ? 'is-fastest' : '',
            q.status === 'accepted' ? 'is-won' : '',
            q.status === 'rejected' || expired ? 'is-out' : '',
            arrived.has(q.id) ? 'arrive' : '',
          ]
            .filter(Boolean)
            .join(' ');
          return (
            <li key={q.id} className={cls} aria-label={`Quote from ${name}`}>
              <div className="q-flags">
                {q.id === lowestPriceId && <span className="flag ok">Lowest price</span>}
                {q.id === fastestId && <span className="flag blue">Shortest lead time</span>}
                {q.status === 'accepted' && <span className="flag ok">Accepted</span>}
                {q.status === 'rejected' && <span className="flag">{QUOTE_STATUS.rejected.label}</span>}
                {expired && <span className="flag bad">Expired</span>}
              </div>
              <h3 className="q-shop">{name}</h3>
              <p className="q-price num">
                {formatMoney(q.price, q.currency)}
                {above !== null && <span className="q-above">+{above}%</span>}
              </p>
              <dl className="q-terms">
                <div>
                  <dt>Lead time</dt>
                  <dd className="num">{q.leadTimeDays} days</dd>
                </div>
                <div>
                  <dt>Valid until</dt>
                  <dd>{formatValidUntil(q.validUntil)}</dd>
                </div>
              </dl>
              {q.notes !== '' && <p className="q-notes pre">{q.notes}</p>}
              {canAccept && q.status === 'submitted' && !expired && (
                <div className="q-act">
                  <ConfirmButton
                    label="Accept quote"
                    confirmLabel={`Award to ${name}`}
                    busy={action.busy}
                    onConfirm={() => void action.run(() => api.post(`/api/jobs/${view.job.id}/quotes/${q.id}/accept`))}
                  />
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {canAccept && (
        <p className="muted small">Accepting a quote awards the job to that shop; the other shops are told they were not selected.</p>
      )}
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}
    </>
  );
}

// ── The shop's view ──────────────────────────────────────────────────────────

function VendorJob({ view, reload, onBack }: { view: VendorJobView; reload(): void; onBack(): void }) {
  const me = useAccount();
  const { job, actions } = view;
  const can = (a: VendorJobView['actions'][number]) => actions.includes(a);
  const action = useAction(reload);
  const current = view.quotes.find((q) => q.status === 'submitted' || q.status === 'accepted' || q.status === 'rejected');
  const [revising, setRevising] = useState(false);
  const outOfIt = view.myStatus === 'declined' || view.myStatus === 'not_selected';
  const ownQuotes = view.quotes.filter((q) => q.status === 'submitted' || q.status === 'accepted').length;

  return (
    <article className="pane-in" aria-labelledby="job-h">
      <BackToRail onBack={onBack} label="All requests" />
      <header className="job-head">
        <p className="eyebrow">
          From {view.client.company}, {view.client.fullName}
        </p>
        <div className="title-row">
          <h1 id="job-h" tabIndex={-1}>
            {job.title}
          </h1>
          <div className="head-actions">
            {can('start_production') && (
              <ConfirmButton
                label="Start production"
                confirmLabel="Mark as in production"
                busy={action.busy}
                onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'in_production' }))}
              />
            )}
            {can('mark_delivered') && (
              <ConfirmButton
                label="Mark delivered"
                confirmLabel="Confirm delivery"
                busy={action.busy}
                onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'delivered' }))}
              />
            )}
          </div>
        </div>
        <Facts job={job} />
        {outOfIt || job.status === 'cancelled' ? (
          <div className="badges">
            {vendorHeaderBadges(job.status, view.myStatus).map((b) => (
              <Badge key={b.label} tone={b.tone}>
                {b.label}
              </Badge>
            ))}
          </div>
        ) : (
          <StepLine status={job.status} currentQuotes={ownQuotes} />
        )}
      </header>
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}
      {job.awardedToMe && job.status === 'awarded' && <Notice tone="ok">The client accepted your quote. Start production when you begin.</Notice>}
      {view.myStatus === 'not_selected' && <Notice>The client awarded this job to another shop.</Notice>}
      {job.status === 'cancelled' && <Notice tone="bad">The client cancelled this job.</Notice>}

      <div className="job-body vendor">
        <div className="job-main">
          <section className="card" aria-labelledby="files-h">
            <div className="card-head">
              <h2 id="files-h">Files</h2>
              <span className="count">{view.files.length}</span>
            </div>
            <FileRows files={view.files} />
          </section>
          <section className="card convo" aria-labelledby="convo-h">
            <div className="card-head">
              <h2 id="convo-h">Conversation with {view.client.company}</h2>
            </div>
            <Thread jobId={job.id} vendorId={me.id} canWrite={can('message')} title={`Messages with ${view.client.company}`} onRead={reload} />
          </section>
        </div>
        <aside className="job-side" aria-label="Your quote and the job's notes">
          <section className="card quote-card" aria-labelledby="quote-h">
            <div className="card-head">
              <h2 id="quote-h">Your quote</h2>
              {current !== undefined && <span className={`chip ${QUOTE_STATUS[current.status].tone}`}>{QUOTE_STATUS[current.status].label}</span>}
            </div>
            {current !== undefined && !revising && (
              <dl className="your-quote">
                <div className="yq-price">
                  <dt>Price</dt>
                  <dd className="num">{formatMoney(current.price, current.currency)}</dd>
                </div>
                <div>
                  <dt>Lead time</dt>
                  <dd className="num">{current.leadTimeDays} days</dd>
                </div>
                <div>
                  <dt>Valid until</dt>
                  <dd>{formatValidUntil(current.validUntil)}</dd>
                </div>
                {current.notes !== '' && (
                  <div className="yq-notes">
                    <dt>Notes</dt>
                    <dd className="pre">{current.notes}</dd>
                  </div>
                )}
              </dl>
            )}
            {current === undefined && !can('quote') && <p className="muted small">No quote.</p>}
            {can('quote') && (current === undefined || current.status !== 'submitted' || revising) && (
              <QuoteFormPanel
                jobId={job.id}
                previous={current}
                done={(sent) => {
                  setRevising(false);
                  if (sent) reload();
                }}
                canCancel={revising}
              />
            )}
            <div className="btn-row">
              {can('quote') && current?.status === 'submitted' && !revising && (
                <Button variant="ghost" onClick={() => setRevising(true)}>
                  Revise quote
                </Button>
              )}
              {can('withdraw_quote') && current?.status === 'submitted' && !revising && (
                <ConfirmButton
                  variant="ghost"
                  label="Withdraw"
                  confirmLabel="Withdraw this quote"
                  busy={action.busy}
                  onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/quotes/${current.id}/withdraw`))}
                />
              )}
              {can('decline') && !revising && (
                <ConfirmButton
                  variant="ghost"
                  label="Decline job"
                  confirmLabel="Decline this job"
                  busy={action.busy}
                  onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/decline`))}
                />
              )}
            </div>
          </section>
          <section className="card" aria-labelledby="notes-h">
            <div className="card-head">
              <h2 id="notes-h">Notes from the client</h2>
            </div>
            <Notes notes={job.notes} />
          </section>
        </aside>
      </div>
    </article>
  );
}

function QuoteFormPanel({
  jobId,
  previous,
  done,
  canCancel,
}: {
  jobId: string;
  previous: QuoteView | undefined;
  done(sent: boolean): void;
  canCancel: boolean;
}) {
  const [form, setForm] = useState<QuoteForm>({
    price: previous?.price ?? '',
    currency: previous?.currency ?? 'INR',
    leadTimeDays: previous !== undefined ? String(previous.leadTimeDays) : '',
    // A revision starts from the previous expiry; a date that has passed is flagged on submit.
    validUntil: previous?.validUntil ?? '',
    notes: previous?.notes ?? '',
  });
  const [errors, setErrors] = useState<Errors>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const set = (key: keyof QuoteForm) => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value });

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found = validateQuote(form, todayUtc());
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    setError(null);
    try {
      await api.post(`/api/jobs/${jobId}/quotes`, {
        price: form.price.trim().replace(/,/g, ''),
        currency: form.currency,
        leadTimeDays: Number(form.leadTimeDays.trim()),
        validUntil: form.validUntil === '' ? null : form.validUntil,
        notes: form.notes.trim(),
      });
      done(true);
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={(e) => void submit(e)} noValidate>
      <div className="row tight">
        <TextInput label="Price" inputMode="decimal" value={form.price} onChange={set('price')} error={errors.price} />
        <Select label="Currency" value={form.currency} onChange={set('currency')} error={errors.currency}>
          {CURRENCIES.map((c) => (
            <option key={c}>{c}</option>
          ))}
        </Select>
      </div>
      <TextInput label="Lead time (days)" inputMode="numeric" value={form.leadTimeDays} onChange={set('leadTimeDays')} error={errors.leadTimeDays} />
      <TextInput
        label="Valid until (optional)"
        hint="Leave empty if the quote does not expire."
        type="date"
        min={todayUtc()}
        value={form.validUntil}
        onChange={set('validUntil')}
        error={errors.validUntil}
      />
      <TextArea label="Notes" hint="What is included: material, finish, delivery, taxes." rows={4} value={form.notes} onChange={set('notes')} error={errors.notes} />
      {error !== null && <Notice tone="bad">{error}</Notice>}
      <div className="btn-row">
        <Button type="submit" busy={busy}>
          {previous?.status === 'submitted' ? 'Send revised quote' : 'Send quote'}
        </Button>
        {canCancel && (
          <Button variant="ghost" onClick={() => done(false)}>
            Keep current quote
          </Button>
        )}
      </div>
    </form>
  );
}
