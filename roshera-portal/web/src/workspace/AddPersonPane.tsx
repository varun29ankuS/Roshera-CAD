import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Link } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { CopyField } from '../components/CopyField';
import { Button, Notice, TextInput } from '../components/ui';
import { addressSearch } from '../lib/workspace';
import { hasErrors, splitList, validateInvite, type Errors, type InviteForm } from '../lib/validation';
import { VendorFields } from '../pages/auth';
import type { Account, Process } from '../types';
import { BackToRail } from './parts';

const empty: InviteForm = { fullName: '', company: '', email: '', phone: '', vendor: { processes: [], materials: '', city: '', capabilityNote: '' } };

interface Invited {
  account: Account;
  link: string;
  emailed: boolean;
}

/**
 * The admin adds a shop or a client. The account is approved at once; the person sets their own
 * password from the invitation link, which the admin can copy and send any way they like.
 */
export function AddPersonPane({ as, onAdded, onBack }: { as: 'vendor' | 'client'; onAdded(): void; onBack(): void }) {
  const [form, setForm] = useState<InviteForm>(empty);
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<Invited | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const shop = as === 'vendor';

  // A different kind of person, or "add another": start again with an empty form.
  useEffect(() => {
    setForm(empty);
    setErrors({});
    setServerError(null);
    setDone(null);
    heading.current?.focus();
  }, [as]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found = validateInvite(form, as);
    setErrors(found);
    setServerError(null);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      const out = await api.post<Invited>('/api/admin/users', {
        role: as,
        email: form.email.trim(),
        fullName: form.fullName.trim(),
        company: form.company.trim(),
        phone: form.phone.trim(),
        ...(shop
          ? {
              vendor: {
                processes: form.vendor.processes,
                materials: splitList(form.vendor.materials),
                city: form.vendor.city.trim(),
                capabilityNote: form.vendor.capabilityNote.trim(),
              },
            }
          : {}),
      });
      setDone(out);
      onAdded();
    } catch (err) {
      if (err instanceof ApiError) {
        const mapped: Errors = {};
        for (const [k, v] of Object.entries(err.fields)) mapped[k.replace(/^vendor\./, '')] = v;
        setErrors(mapped);
      }
      setServerError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  const toggle = (p: Process) =>
    setForm((f) => ({
      ...f,
      vendor: { ...f.vendor, processes: f.vendor.processes.includes(p) ? f.vendor.processes.filter((x) => x !== p) : [...f.vendor.processes, p] },
    }));

  if (done !== null) {
    const who = done.account;
    return (
      <article className="pane-in" aria-labelledby="added-h">
        <BackToRail onBack={onBack} label="Back" />
        <header className="job-head">
          <p className="eyebrow">{shop ? 'Shop added' : 'Client added'}</p>
          <h1 id="added-h" tabIndex={-1} ref={heading}>
            {who.company} is on the portal
          </h1>
        </header>
        <section className="card invite-card" aria-labelledby="link-h">
          <div className="card-head">
            <h2 id="link-h">Send {who.fullName} this link</h2>
            <span className="chip amber">Invited, not joined yet</span>
          </div>
          <p className="small">
            Opening it lets {who.fullName} choose a password and start, as an approved {shop ? 'shop' : 'client'}. It works once, for 7 days.
          </p>
          <CopyField label="Invitation link" value={done.link} autoSelect hint="Paste it into WhatsApp or a mail." />
          {done.emailed ? (
            <Notice tone="ok">The same link was emailed to {who.email}.</Notice>
          ) : (
            <Notice tone="amber">This server has no mail set up, so no email went out. Send the link yourself.</Notice>
          )}
          <div className="btn-row">
            <Button
              onClick={() => {
                setDone(null);
                setForm(empty);
                setTimeout(() => heading.current?.focus(), 0);
              }}
            >
              {shop ? 'Add another shop' : 'Add another client'}
            </Button>
            {!shop && (
              <Link className="btn ghost" to={`/?new=1&for=${encodeURIComponent(who.id)}`}>
                Post a job for {who.company}
              </Link>
            )}
            <Link className="btn ghost" to={`/${addressSearch({ kind: 'account', accountId: who.id })}`}>
              Open the account
            </Link>
          </div>
        </section>
      </article>
    );
  }

  return (
    <article className="pane-in" aria-labelledby="add-h">
      <BackToRail onBack={onBack} label="Back" />
      <header className="job-head">
        <p className="eyebrow">{shop ? 'Add a shop' : 'Add a client'}</p>
        <h1 id="add-h" tabIndex={-1} ref={heading}>
          {shop ? 'Bring a machine shop onto the portal' : 'Bring a client onto the portal'}
        </h1>
        <p className="muted lede">
          {shop
            ? 'The shop is approved at once and can receive jobs. They set their own password from the invitation link.'
            : 'The client is approved at once. They set their own password from the invitation link, and you can post a job for them straight away.'}
        </p>
      </header>
      <form className="card form-card" onSubmit={(e) => void submit(e)} noValidate>
        <div className="row two">
          <TextInput label={shop ? 'Contact name' : 'Name'} autoComplete="off" value={form.fullName} onChange={(e) => setForm({ ...form, fullName: e.target.value })} error={errors.fullName} />
          <TextInput label="Company" autoComplete="off" value={form.company} onChange={(e) => setForm({ ...form, company: e.target.value })} error={errors.company} />
          <TextInput label="Email" type="email" autoComplete="off" value={form.email} onChange={(e) => setForm({ ...form, email: e.target.value })} error={errors.email} />
          <TextInput label="Phone" type="tel" autoComplete="off" value={form.phone} onChange={(e) => setForm({ ...form, phone: e.target.value })} error={errors.phone} />
        </div>
        {shop && <VendorFields value={form.vendor} errors={errors} onToggle={toggle} onChange={(k, v) => setForm({ ...form, vendor: { ...form.vendor, [k]: v } })} />}
        {serverError !== null && <Notice tone="bad">{serverError}</Notice>}
        <div className="btn-row">
          <Button type="submit" busy={busy}>
            {shop ? 'Add the shop and make the link' : 'Add the client and make the link'}
          </Button>
          <Button variant="ghost" onClick={onBack}>
            Cancel
          </Button>
        </div>
      </form>
    </article>
  );
}
