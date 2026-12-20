import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { Link, useParams } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { ConfirmButton } from '../components/ConfirmButton';
import { FileDrop, FileList } from '../components/files';
import { Thread } from '../components/Thread';
import { Badge, Button, Kicker, Loading, Notice, Select, TextArea, TextInput, Unread } from '../components/ui';
import {
  bestOf,
  currentQuotes,
  formatDate,
  formatMoney,
  formatValidUntil,
  isExpired,
  JOB_STATUS,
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
import { useAccount, useLiveRefresh } from '../session';
import type { DirectoryVendor, JobView, OwnerJobView, Process, QuoteView, VendorJobView } from '../types';
import { JobFields, jobPayload } from './NewJob';

export function JobPage() {
  const { id = '' } = useParams();
  const [view, setView] = useState<JobView | null>(null);
  const [error, setError] = useState<{ status: number; message: string } | null>(null);

  const load = useCallback(() => {
    api
      .get<JobView>(`/api/jobs/${id}`)
      .then((v) => {
        setView(v);
        setError(null);
      })
      .catch((err: unknown) =>
        setError({ status: err instanceof ApiError ? err.status : 0, message: errorMessage(err) }),
      );
  }, [id]);
  useEffect(load, [load]);
  useLiveRefresh(id, load);

  if (error !== null && view === null) {
    return (
      <div className="empty">
        <h1>{error.status === 404 ? 'Job not found' : 'Could not load this job'}</h1>
        <p>{error.status === 404 ? 'It does not exist, or it was not shared with you.' : error.message}</p>
        <Link to="/">Back to your jobs</Link>
      </div>
    );
  }
  if (view === null) return <Loading what="the job" />;
  return view.access === 'vendor' ? <VendorJob view={view} reload={load} /> : <OwnerJob view={view} reload={load} />;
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

function Details({ job }: { job: OwnerJobView['job'] | VendorJobView['job'] }) {
  return (
    <dl className="details">
      <div>
        <dt>Material</dt>
        <dd>{job.material}</dd>
      </div>
      <div>
        <dt>Quantity</dt>
        <dd>{job.quantity}</dd>
      </div>
      <div>
        <dt>Needed by</dt>
        <dd>{job.neededBy === null ? 'Not set' : formatDate(job.neededBy)}</dd>
      </div>
      {job.notes !== '' && (
        <div className="full">
          <dt>Notes</dt>
          <dd className="pre">{job.notes}</dd>
        </div>
      )}
    </dl>
  );
}

// ── The client's (and admin's) page ──────────────────────────────────────────

function OwnerJob({ view, reload }: { view: OwnerJobView; reload(): void }) {
  const { job, actions } = view;
  const readOnly = view.access === 'admin';
  const can = (a: OwnerJobView['actions'][number]) => actions.includes(a);
  const action = useAction(reload);
  const [editing, setEditing] = useState(false);
  const [threadVendor, setThreadVendor] = useState<string | null>(null);
  const vendorName = useMemo(() => new Map(view.vendors.map((v) => [v.id, v.company])), [view.vendors]);
  const selected = threadVendor ?? view.vendors[0]?.id ?? null;
  const isDraft = job.status === 'draft';

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>{readOnly ? `${view.client.company} · read-only admin view` : isDraft ? 'Draft job · steps 2 and 3' : 'Job'}</Kicker>
          <h1>{job.title}</h1>
          <div className="badges">
            <Badge tone={JOB_STATUS[job.status].tone}>{JOB_STATUS[job.status].label}</Badge>
            {job.awardedVendorId !== null && (
              <span className="muted">Awarded to {vendorName.get(job.awardedVendorId) ?? 'a shop'}</span>
            )}
          </div>
        </div>
        <div className="head-actions">
          {can('close') && (
            <ConfirmButton label="Parts received: close job" confirmLabel="Close this job" onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'closed' }))} busy={action.busy} />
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
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}

      {/* The side column has a "checks" grid area above the shops list (see .job-grid in styles.css).
          It is reserved for v2, when the kernel checks each upload; nothing renders there in v1. */}
      <div className="job-grid">
        <div className="job-main">
          <section className="panel" aria-labelledby="details-h">
            <div className="panel-head">
              <h2 id="details-h">Details</h2>
              {can('edit') && !editing && (
                <Button variant="ghost" className="small" onClick={() => setEditing(true)}>
                  Edit
                </Button>
              )}
            </div>
            {editing ? <EditJob view={view} done={() => { setEditing(false); reload(); }} /> : <Details job={job} />}
          </section>

          <section className="panel" aria-labelledby="files-h">
            <h2 id="files-h">Files</h2>
            <FileList
              files={view.files}
              onDelete={can('delete_file') ? (f) => void action.run(() => api.del(`/api/jobs/${job.id}/files/${f.id}`)) : undefined}
            />
            {can('upload') && <FileDrop uploadPath={`/api/jobs/${job.id}/files`} onUploaded={reload} />}
          </section>

          {can('send') && <ShopPicker view={view} reload={reload} />}

          {!isDraft && (
            <section className="panel" aria-labelledby="quotes-h">
              <h2 id="quotes-h">Quotes</h2>
              <QuoteComparison view={view} vendorName={vendorName} reload={reload} />
            </section>
          )}

          {!isDraft && selected !== null && (
            <section className="panel" aria-labelledby="threads-h">
              <h2 id="threads-h">Messages</h2>
              <div className="tabs" role="tablist" aria-label="Conversations, one per shop">
                {view.vendors.map((v) => (
                  <button
                    key={v.id}
                    type="button"
                    role="tab"
                    aria-selected={v.id === selected}
                    className={v.id === selected ? 'on' : ''}
                    onClick={() => setThreadVendor(v.id)}
                  >
                    {v.company} <Unread count={v.unread} />
                  </button>
                ))}
              </div>
              <Thread
                key={selected}
                jobId={job.id}
                vendorId={selected}
                canWrite={!readOnly}
                title={`Conversation with ${vendorName.get(selected) ?? 'the shop'}`}
                onRead={reload}
              />
            </section>
          )}
        </div>

        <aside className="job-side" aria-label="Shops on this job">
          <section className="panel">
            <h2>Shops</h2>
            {view.vendors.length === 0 ? (
              <p className="muted">Not sent to any shop yet.</p>
            ) : (
              <ul className="shops">
                {view.vendors.map((v) => (
                  <li key={v.id}>
                    <button type="button" className="shop" onClick={() => setThreadVendor(v.id)} aria-label={`Open conversation with ${v.company}`}>
                      <b>{v.company}</b>
                      <span className="muted">
                        {v.fullName}
                        {v.city !== '' ? ` · ${v.city}` : ''}
                      </span>
                    </button>
                    <span className="badges">
                      <Badge tone={VENDOR_STATUS[v.status].tone}>{VENDOR_STATUS[v.status].label}</Badge>
                      <Unread count={v.unread} />
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </aside>
      </div>
    </>
  );
}

function EditJob({ view, done }: { view: OwnerJobView; done(): void }) {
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
      done();
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={(e) => void submit(e)} noValidate>
      <JobFields form={form} errors={errors} onChange={setForm} />
      {error !== null && <Notice tone="bad">{error}</Notice>}
      <div className="btn-row">
        <Button type="submit" busy={busy}>
          Save details
        </Button>
        <Button variant="ghost" onClick={done}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

function ShopPicker({ view, reload }: { view: OwnerJobView; reload(): void }) {
  const [process, setProcess] = useState<Process | ''>('');
  const [city, setCity] = useState('');
  const [shops, setShops] = useState<DirectoryVendor[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(view.job.status === 'draft');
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
      <section className="panel">
        <Button variant="ghost" onClick={() => setOpen(true)}>
          Send to more shops
        </Button>
      </section>
    );
  }

  return (
    <section className="panel" aria-labelledby="shops-h">
      <h2 id="shops-h">{view.job.status === 'draft' ? 'Choose shops and send' : 'Send to more shops'}</h2>
      <p className="muted">Only shops approved by Roshera are listed. Each shop sees the job and its files, and only its own conversation with you.</p>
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
      {shops !== null && shops.length === 0 && <p className="muted">No approved shops match these filters.</p>}
      {shops !== null && shops.length > 0 && (
        <ul className="directory">
          {shops.map((s) => {
            const sent = already.has(s.id);
            return (
              <li key={s.id} className={chosen.has(s.id) ? 'on' : ''}>
                <label>
                  <input type="checkbox" disabled={sent} checked={sent || chosen.has(s.id)} onChange={() => toggle(s.id)} />
                  <span>
                    <b>{s.company}</b> <span className="muted">· {s.city}</span>
                    {sent && <span className="mono muted"> · already sent</span>}
                    <span className="tags">
                      {s.processes.map((p) => (
                        <span key={p} className="tag mono">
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
        {view.job.status !== 'draft' && (
          <Button variant="ghost" onClick={() => setOpen(false)}>
            Close
          </Button>
        )}
      </div>
    </section>
  );
}

function QuoteComparison({ view, vendorName, reload }: { view: OwnerJobView; vendorName: Map<string, string>; reload(): void }) {
  const quotes = currentQuotes(view.quotes);
  const { lowestPriceId, fastestId } = bestOf(quotes);
  const today = todayUtc();
  const action = useAction(reload);
  const canAccept = view.actions.includes('accept_quote');

  if (quotes.length === 0) {
    return <p className="muted">No quotes yet. Shops are told by email; their quotes appear here as they arrive.</p>;
  }
  return (
    <>
      <div className="table-wrap">
        <table className="quotes">
          <thead>
            <tr>
              <th scope="col">Shop</th>
              <th scope="col">Price</th>
              <th scope="col">Lead time</th>
              <th scope="col">Valid until</th>
              <th scope="col">Notes</th>
              <th scope="col">
                <span className="sr-only">Action</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {quotes.map((q: QuoteView) => {
              const expired = q.status === 'submitted' && isExpired(q.validUntil, today);
              const name = vendorName.get(q.vendorId) ?? 'Shop';
              return (
                <tr key={q.id} className={q.status === 'accepted' ? 'won' : ''}>
                  <td data-label="Shop">
                    <b>{name}</b>
                    {q.status !== 'submitted' && (
                      <>
                        {' '}
                        <Badge tone={QUOTE_STATUS[q.status].tone}>{QUOTE_STATUS[q.status].label}</Badge>
                      </>
                    )}
                  </td>
                  <td data-label="Price" className="num">
                    {formatMoney(q.price, q.currency)}
                    {q.id === lowestPriceId && <span className="mark mono">lowest</span>}
                  </td>
                  <td data-label="Lead time" className="num">
                    {q.leadTimeDays} days
                    {q.id === fastestId && <span className="mark mono">fastest</span>}
                  </td>
                  <td data-label="Valid until">
                    {formatValidUntil(q.validUntil)}
                    {expired && <span className="mark bad mono">expired</span>}
                  </td>
                  <td data-label="Notes" className="pre">
                    {q.notes === '' ? '—' : q.notes}
                  </td>
                  <td data-label="">
                    {canAccept && q.status === 'submitted' && !expired && (
                      <ConfirmButton
                        label="Accept"
                        confirmLabel={`Award to ${name}`}
                        busy={action.busy}
                        onConfirm={() => void action.run(() => api.post(`/api/jobs/${view.job.id}/quotes/${q.id}/accept`))}
                      />
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {canAccept && (
        <p className="muted small">Accepting a quote awards the job to that shop; the other shops are told they were not selected.</p>
      )}
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}
    </>
  );
}

// ── The shop's page ──────────────────────────────────────────────────────────

function VendorJob({ view, reload }: { view: VendorJobView; reload(): void }) {
  const me = useAccount();
  const { job, actions } = view;
  const can = (a: VendorJobView['actions'][number]) => actions.includes(a);
  const action = useAction(reload);
  const current = view.quotes.find((q) => q.status === 'submitted' || q.status === 'accepted' || q.status === 'rejected');
  const [revising, setRevising] = useState(false);

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>
            {view.client.company} · {view.client.fullName}
          </Kicker>
          <h1>{job.title}</h1>
          <div className="badges">
            {vendorHeaderBadges(job.status, view.myStatus).map((b) => (
              <Badge key={b.label} tone={b.tone}>
                {b.label}
              </Badge>
            ))}
          </div>
        </div>
        <div className="head-actions">
          {can('start_production') && (
            <ConfirmButton label="Start production" confirmLabel="Mark as in production" busy={action.busy} onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'in_production' }))} />
          )}
          {can('mark_delivered') && (
            <ConfirmButton label="Mark delivered" confirmLabel="Confirm delivery" busy={action.busy} onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/status`, { status: 'delivered' }))} />
          )}
        </div>
      </div>
      {action.error !== null && <Notice tone="bad">{action.error}</Notice>}
      {job.awardedToMe && job.status === 'awarded' && <Notice tone="ok">The client accepted your quote. Start production when you begin.</Notice>}
      {view.myStatus === 'not_selected' && <Notice>The client awarded this job to another shop.</Notice>}
      {job.status === 'cancelled' && <Notice tone="bad">The client cancelled this job.</Notice>}

      <div className="job-grid">
        <div className="job-main">
          <section className="panel" aria-labelledby="details-h">
            <h2 id="details-h">Details</h2>
            <Details job={job} />
          </section>
          <section className="panel" aria-labelledby="files-h">
            <h2 id="files-h">Files</h2>
            <FileList files={view.files} />
          </section>
          <section className="panel">
            <Thread jobId={job.id} vendorId={me.id} canWrite={can('message')} title={`Messages with ${view.client.company}`} onRead={reload} />
          </section>
        </div>
        <aside className="job-side" aria-label="Your quote">
          <section className="panel" aria-labelledby="quote-h">
            <h2 id="quote-h">Your quote</h2>
            {current !== undefined && !revising && (
              <dl className="details one">
                <div>
                  <dt>Price</dt>
                  <dd className="big">{formatMoney(current.price, current.currency)}</dd>
                </div>
                <div>
                  <dt>Lead time</dt>
                  <dd>{current.leadTimeDays} days</dd>
                </div>
                <div>
                  <dt>Valid until</dt>
                  <dd>{formatValidUntil(current.validUntil)}</dd>
                </div>
                {current.notes !== '' && (
                  <div>
                    <dt>Notes</dt>
                    <dd className="pre">{current.notes}</dd>
                  </div>
                )}
                <div>
                  <dt>Status</dt>
                  <dd>
                    <Badge tone={QUOTE_STATUS[current.status].tone}>{QUOTE_STATUS[current.status].label}</Badge>
                  </dd>
                </div>
              </dl>
            )}
            {current === undefined && !can('quote') && <p className="muted">No quote.</p>}
            {can('quote') && (current === undefined || current.status !== 'submitted' || revising) && (
              <QuoteFormPanel jobId={job.id} previous={current} done={() => { setRevising(false); reload(); }} />
            )}
            <div className="btn-row">
              {can('quote') && current?.status === 'submitted' && !revising && (
                <Button variant="ghost" onClick={() => setRevising(true)}>
                  Revise quote
                </Button>
              )}
              {can('withdraw_quote') && current?.status === 'submitted' && !revising && (
                <ConfirmButton variant="ghost" label="Withdraw" confirmLabel="Withdraw this quote" busy={action.busy} onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/quotes/${current.id}/withdraw`))} />
              )}
              {can('decline') && !revising && (
                <ConfirmButton variant="ghost" label="Decline job" confirmLabel="Decline this job" busy={action.busy} onConfirm={() => void action.run(() => api.post(`/api/jobs/${job.id}/decline`))} />
              )}
            </div>
          </section>
        </aside>
      </div>
    </>
  );
}

function QuoteFormPanel({ jobId, previous, done }: { jobId: string; previous: QuoteView | undefined; done(): void }) {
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
      done();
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
      <Button type="submit" busy={busy}>
        {previous?.status === 'submitted' ? 'Send revised quote' : 'Send quote'}
      </Button>
    </form>
  );
}
