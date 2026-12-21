import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { api, ApiError, errorMessage } from '../api';
import { ConfirmButton } from '../components/ConfirmButton';
import { copyText, CopyField } from '../components/CopyField';
import { Button, Loading, Notice, TextInput } from '../components/ui';
import { formatDate } from '../lib/status';
import { isInvitedNotJoined } from '../lib/workspace';
import { hasErrors, splitList, validateProfile, validateVendor, type Errors, type VendorForm } from '../lib/validation';
import { VendorFields } from '../pages/auth';
import { useSession } from '../session';
import type { Account, AccountStatus, Process, Role } from '../types';
import { BackToRail } from './parts';

const STATUS: Record<AccountStatus, { label: string; tone: string }> = {
  pending: { label: 'Waiting for approval', tone: 'amber' },
  approved: { label: 'Approved', tone: 'ok' },
  suspended: { label: 'Suspended', tone: 'bad' },
};
const ROLE_LABEL: Record<Role, string> = { client: 'Client', vendor: 'Shop', admin: 'Admin' };

interface ProfileForm {
  fullName: string;
  company: string;
  phone: string;
  vendor: VendorForm;
}

function toForm(u: Account): ProfileForm {
  return {
    fullName: u.fullName,
    company: u.company,
    phone: u.phone,
    vendor: {
      processes: u.vendor?.processes ?? [],
      materials: (u.vendor?.materials ?? []).join(', '),
      city: u.vendor?.city ?? '',
      capabilityNote: u.vendor?.capabilityNote ?? '',
    },
  };
}

/** One account, for the admin: approve, suspend, and edit what the person entered. */
export function AccountPane({ accountId, onChanged, onBack }: { accountId: string; onChanged(): void; onBack(): void }) {
  const [user, setUser] = useState<Account | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<ProfileForm | null>(null);
  const [errors, setErrors] = useState<Errors>({});
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);

  const { subscribe } = useSession();
  const loaded = useRef<Account | null>(null);
  const formRef = useRef<ProfileForm | null>(null);
  formRef.current = form;

  const fill = useCallback((u: Account) => {
    setUser(u);
    setForm(toForm(u));
    loaded.current = u;
  }, []);

  // Live: when the account list changes (the person confirms their email, another admin approves),
  // the status and buttons follow at once. The form is refreshed only if it has no unsaved edits.
  const load = useCallback(() => {
    api
      .get<Account>(`/api/admin/users/${accountId}`)
      .then((u) => {
        const before = loaded.current;
        const untouched = before === null || formRef.current === null || JSON.stringify(formRef.current) === JSON.stringify(toForm(before));
        setUser(u);
        loaded.current = u;
        if (untouched) setForm(toForm(u));
      })
      .catch((err: unknown) => setLoadError(errorMessage(err)));
  }, [accountId]);

  useEffect(load, [load]);
  useEffect(
    () =>
      subscribe((e) => {
        if (e.kind === 'accounts' || e.kind === 'resync') load();
      }),
    [subscribe, load],
  );

  if (loadError !== null && user === null) {
    return (
      <div className="pane-in">
        <BackToRail onBack={onBack} label="Back" />
        <div className="empty-pane">
          <h1>Could not open this account</h1>
          <p>{loadError}</p>
        </div>
      </div>
    );
  }
  if (user === null || form === null) {
    return (
      <div className="pane-in">
        <Loading what="the account" />
      </div>
    );
  }
  const isVendor = user.role === 'vendor';
  const notJoined = isInvitedNotJoined(user);
  const status = notJoined ? { label: 'Invited, not joined yet', tone: 'amber' } : STATUS[user.status];

  async function save(e: FormEvent) {
    e.preventDefault();
    if (form === null || user === null) return;
    const found = validateProfile(form);
    if (isVendor) validateVendor(form.vendor, found);
    setErrors(found);
    setSaved(false);
    if (hasErrors(found)) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await api.patch<Account>(`/api/admin/users/${user.id}`, {
        fullName: form.fullName.trim(),
        company: form.company.trim(),
        phone: form.phone.trim(),
        ...(isVendor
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
      fill(updated);
      setSaved(true);
      onChanged();
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function act(what: 'approve' | 'suspend') {
    setError(null);
    try {
      fill(await api.post<Account>(`/api/admin/users/${accountId}/${what}`));
      onChanged();
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  const toggle = (p: Process) =>
    setForm((f) =>
      f === null
        ? f
        : { ...f, vendor: { ...f.vendor, processes: f.vendor.processes.includes(p) ? f.vendor.processes.filter((x) => x !== p) : [...f.vendor.processes, p] } },
    );

  return (
    <article className="pane-in" aria-labelledby="acct-h">
      <BackToRail onBack={onBack} label="Back" />
      <header className="job-head">
        <p className="eyebrow">
          {ROLE_LABEL[user.role]} account, {user.invited ? 'added by Roshera' : 'signed up'} {formatDate(user.createdAt)}
        </p>
        <div className="title-row">
          <h1 id="acct-h" tabIndex={-1}>
            {user.company}
          </h1>
          {user.role !== 'admin' && (
            <div className="head-actions">
              {user.status !== 'approved' && (
                <Button disabled={!user.emailVerified && !(user.invited && !user.joined)} onClick={() => void act('approve')}>
                  Approve
                </Button>
              )}
              {user.status !== 'suspended' && (
                <ConfirmButton variant="ghost" label="Suspend" confirmLabel="Suspend and sign out" onConfirm={() => void act('suspend')} />
              )}
            </div>
          )}
        </div>
        <dl className="facts">
          <div>
            <dt>Person</dt>
            <dd>{user.fullName}</dd>
          </div>
          <div>
            <dt>Email</dt>
            <dd>
              <a href={`mailto:${user.email}`}>{user.email}</a>
            </dd>
          </div>
          <div>
            <dt>Status</dt>
            <dd>
              <span className={`chip ${status.tone}`}>{status.label}</span>
            </dd>
          </div>
        </dl>
        {!user.emailVerified && !notJoined && (
          <Notice tone="amber">This person has not confirmed their email address yet; they can be approved once they do.</Notice>
        )}
      </header>
      {notJoined && <InviteBox account={user} />}
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {user.role === 'admin' ? (
        <Notice>Admin accounts are managed with the create-admin command.</Notice>
      ) : (
        <form className="card form-card" onSubmit={(e) => void save(e)} noValidate aria-labelledby="acct-edit-h">
          <div className="card-head">
            <h2 id="acct-edit-h">{isVendor ? 'Shop details' : 'Client details'}</h2>
          </div>
          <TextInput label="Name" value={form.fullName} onChange={(e) => setForm({ ...form, fullName: e.target.value })} error={errors.fullName} />
          <TextInput label="Company" value={form.company} onChange={(e) => setForm({ ...form, company: e.target.value })} error={errors.company} />
          <TextInput label="Phone" value={form.phone} onChange={(e) => setForm({ ...form, phone: e.target.value })} error={errors.phone} />
          {isVendor && (
            <VendorFields value={form.vendor} errors={errors} onToggle={toggle} onChange={(k, v) => setForm({ ...form, vendor: { ...form.vendor, [k]: v } })} />
          )}
          {saved && <Notice tone="ok">Saved.</Notice>}
          <Button type="submit" busy={busy}>
            Save details
          </Button>
        </form>
      )}
    </article>
  );
}

/**
 * For someone added by the admin who has not set a password yet: a fresh invitation link to copy
 * (to send by WhatsApp or any other way), or the invitation mailed again. Links are stored only
 * as hashes, so an earlier link cannot be shown again: each new one replaces the last.
 */
function InviteBox({ account }: { account: Account }) {
  const [link, setLink] = useState<string | null>(null);
  const [note, setNote] = useState<{ tone: 'ok' | 'amber' | 'bad'; text: string } | null>(null);
  const [busy, setBusy] = useState<'copy' | 'mail' | null>(null);

  async function make(mail: boolean) {
    setBusy(mail ? 'mail' : 'copy');
    setNote(null);
    try {
      const out = await api.post<{ link: string; emailed: boolean }>(`/api/admin/users/${account.id}/invite`, { mail });
      setLink(out.link);
      if (mail) {
        setNote(
          out.emailed
            ? { tone: 'ok', text: `A new invitation went to ${account.email}. Earlier links no longer work.` }
            : { tone: 'amber', text: 'This server has no mail set up, so no email went out. Send the new link below yourself.' },
        );
      } else {
        const copied = await copyText(out.link);
        setNote(
          copied
            ? { tone: 'ok', text: 'New link copied. Earlier links no longer work.' }
            : { tone: 'amber', text: 'New link made; copy it from the box below. Earlier links no longer work.' },
        );
      }
    } catch (err) {
      setNote({ tone: 'bad', text: errorMessage(err) });
    } finally {
      setBusy(null);
    }
  }

  return (
    <section className="card invite-card" aria-labelledby="invite-h">
      <div className="card-head">
        <h2 id="invite-h">Invited, not joined yet</h2>
      </div>
      <p className="small muted">
        {account.fullName} has not set a password yet. Send them a link: it works once, for 7 days. Making a new link stops every earlier one.
      </p>
      <div className="btn-row">
        <Button busy={busy === 'copy'} onClick={() => void make(false)}>
          Copy invite link
        </Button>
        <Button variant="ghost" busy={busy === 'mail'} onClick={() => void make(true)}>
          Resend the invitation email
        </Button>
      </div>
      {note !== null && <Notice tone={note.tone}>{note.text}</Notice>}
      {link !== null && <CopyField label="Invitation link" value={link} autoSelect />}
    </section>
  );
}
