import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Link } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { emptyJob, JobFields, jobPayload } from '../components/JobFields';
import { Button, Notice, Select } from '../components/ui';
import { addressSearch } from '../lib/workspace';
import { hasErrors, todayUtc, validateJob, type Errors, type JobForm } from '../lib/validation';
import type { UserListItem } from '../types';
import { BackToRail } from './parts';

interface Props {
  onCreated(id: string): void;
  onCancel(): void;
  /**
   * The admin posts the job in a client's name: the approved clients to choose from (null while
   * loading), and the one to start with. Absent for a client starting their own job.
   */
  forClient?: { clients: UserListItem[] | null; initial: string | null };
}

/**
 * A new job, in the workspace's right pane. Saving makes a private draft and selects it in place,
 * where its files and shops are added.
 */
export function NewJobPane({ onCreated, onCancel, forClient }: Props) {
  const [form, setForm] = useState<JobForm>(emptyJob);
  const [clientId, setClientId] = useState<string>(forClient?.initial ?? '');
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => heading.current?.focus(), []);
  const admin = forClient !== undefined;
  const clients = forClient?.clients ?? null;
  const chosen = clients?.find((c) => c.id === clientId);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found = validateJob(form, todayUtc());
    if (admin && chosen === undefined) found.clientId = 'Choose the client this job is for.';
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    setServerError(null);
    try {
      const { id } = admin
        ? await api.post<{ id: string }>('/api/admin/jobs', { clientId, ...jobPayload(form) })
        : await api.post<{ id: string }>('/api/jobs', jobPayload(form));
      onCreated(id);
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setServerError(errorMessage(err));
      setBusy(false);
    }
  }

  if (admin && clients !== null && clients.length === 0) {
    return (
      <article className="pane-in new-job" aria-labelledby="new-job-h">
        <BackToRail onBack={onCancel} label="Back" />
        <div className="empty-pane first">
          <h1 id="new-job-h" ref={heading} tabIndex={-1}>
            Add a client first
          </h1>
          <p>A job is always in a client's name: they compare the quotes and award it. Add the client, then post the job for them.</p>
          <Link className="btn" to={`/${addressSearch({ kind: 'add', as: 'client' })}`}>
            Add a client
          </Link>
        </div>
      </article>
    );
  }

  return (
    <article className="pane-in new-job" aria-labelledby="new-job-h">
      <BackToRail onBack={onCancel} label={admin ? 'Back' : 'All jobs'} />
      <header className="job-head">
        <p className="eyebrow">{admin ? 'New job for a client' : 'New job'}</p>
        <h1 id="new-job-h" ref={heading} tabIndex={-1}>
          {admin ? 'Post a job in a client’s name' : 'What do you need made?'}
        </h1>
        {admin && (
          <p className="muted lede">
            For a drawing that came by WhatsApp or mail. The job is the client’s: they see it as theirs, marked “posted by Roshera”, and
            they compare the quotes and award it. You add the files and send it to shops.
          </p>
        )}
        <ol className="steps-hint" aria-label="How a job goes out">
          <li aria-current="step">Describe the part</li>
          <li>Add the STEP file and drawing</li>
          <li>Choose shops and send</li>
        </ol>
      </header>
      <form className="card form-card" onSubmit={(e) => void submit(e)} noValidate>
        {admin && (
          <Select label="Client" value={clientId} onChange={(e) => setClientId(e.target.value)} error={errors.clientId}>
            <option value="">{clients === null ? 'Loading clients…' : 'Choose a client'}</option>
            {(clients ?? []).map((c) => (
              <option key={c.id} value={c.id}>
                {c.company} ({c.fullName}){c.joined ? '' : ', not joined yet'}
              </option>
            ))}
          </Select>
        )}
        <JobFields form={form} errors={errors} onChange={setForm} />
        {serverError !== null && <Notice tone="bad">{serverError}</Notice>}
        <div className="btn-row">
          <Button type="submit" busy={busy}>
            Save draft and add files
          </Button>
          <Button variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        </div>
        <p className="muted small">
          {admin
            ? `The job stays a draft until it is sent to shops.${chosen !== undefined ? ` ${chosen.company} sees it in their jobs at once.` : ''}`
            : 'The job stays a private draft until you send it to shops.'}
        </p>
      </form>
    </article>
  );
}
