import { useState, type FormEvent } from 'react';
import { useNavigate } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { Button, Kicker, Notice, TextArea, TextInput } from '../components/ui';
import { hasErrors, todayUtc, validateJob, type Errors, type JobForm } from '../lib/validation';

export const emptyJob: JobForm = { title: '', material: '', quantity: '1', neededBy: '', notes: '' };

export function jobPayload(f: JobForm): Record<string, unknown> {
  return {
    title: f.title.trim(),
    material: f.material.trim(),
    quantity: Number(f.quantity.trim()),
    neededBy: f.neededBy === '' ? null : f.neededBy,
    notes: f.notes.trim(),
  };
}

export function JobFields({ form, errors, onChange }: { form: JobForm; errors: Errors; onChange(f: JobForm): void }) {
  const set = (key: keyof JobForm) => (e: { target: { value: string } }) => onChange({ ...form, [key]: e.target.value });
  return (
    <>
      <TextInput label="Title" hint="What the part is, e.g. Motor bracket, rev B" value={form.title} onChange={set('title')} error={errors.title} maxLength={160} />
      <div className="row">
        <TextInput label="Material" hint="e.g. Aluminium 6061-T6" value={form.material} onChange={set('material')} error={errors.material} maxLength={120} />
        <TextInput label="Quantity" inputMode="numeric" value={form.quantity} onChange={set('quantity')} error={errors.quantity} />
        <TextInput label="Needed by (optional)" type="date" min={todayUtc()} value={form.neededBy} onChange={set('neededBy')} error={errors.neededBy} />
      </div>
      <TextArea
        label="Notes for the shops"
        hint="Finish, tolerances that matter, inspection, packing. Up to 5000 characters."
        rows={5}
        value={form.notes}
        onChange={set('notes')}
        error={errors.notes}
      />
    </>
  );
}

/** Step 1 of a job: the details. Saving makes a draft; files and shops follow on the job page. */
export function NewJob() {
  const navigate = useNavigate();
  const [form, setForm] = useState<JobForm>(emptyJob);
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found = validateJob(form, todayUtc());
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    setServerError(null);
    try {
      const { id } = await api.post<{ id: string }>('/api/jobs', jobPayload(form));
      navigate(`/jobs/${id}`);
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setServerError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>New job · step 1 of 3</Kicker>
          <h1>What do you need made?</h1>
        </div>
      </div>
      <ol className="progress-steps mono" aria-label="Steps">
        <li aria-current="step">1 · Details</li>
        <li>2 · Files</li>
        <li>3 · Choose shops and send</li>
      </ol>
      <form className="panel narrow" onSubmit={(e) => void submit(e)} noValidate>
        <JobFields form={form} errors={errors} onChange={setForm} />
        {serverError !== null && <Notice tone="bad">{serverError}</Notice>}
        <Button type="submit" busy={busy}>
          Save and add files
        </Button>
        <p className="muted">The job stays a private draft until you send it to shops.</p>
      </form>
    </>
  );
}
