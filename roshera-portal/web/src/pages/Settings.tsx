import { useState, type FormEvent } from 'react';
import { api, ApiError, errorMessage } from '../api';
import { Button, Kicker, Notice, TextInput } from '../components/ui';
import {
  hasErrors,
  PASSWORD_MIN,
  splitList,
  validatePassword,
  validateProfile,
  validateVendor,
  type Errors,
  type VendorForm,
} from '../lib/validation';
import { useAccount, useSession } from '../session';
import type { Process } from '../types';
import { VendorFields } from './auth';

export function Settings() {
  const account = useAccount();
  const { refresh } = useSession();
  const isVendor = account.role === 'vendor';
  const [form, setForm] = useState({
    fullName: account.fullName,
    company: account.company,
    phone: account.phone,
    vendor: {
      processes: account.vendor?.processes ?? [],
      materials: (account.vendor?.materials ?? []).join(', '),
      city: account.vendor?.city ?? '',
      capabilityNote: account.vendor?.capabilityNote ?? '',
    } as VendorForm,
  });
  const [errors, setErrors] = useState<Errors>({});
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  async function save(e: FormEvent) {
    e.preventDefault();
    const found = validateProfile(form);
    if (isVendor) validateVendor(form.vendor, found);
    setErrors(found);
    setNote(null);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      await api.patch('/api/me', {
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
      await refresh();
      setNote({ ok: true, text: 'Saved.' });
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setNote({ ok: false, text: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  const toggle = (p: Process) =>
    setForm((f) => ({
      ...f,
      vendor: { ...f.vendor, processes: f.vendor.processes.includes(p) ? f.vendor.processes.filter((x) => x !== p) : [...f.vendor.processes, p] },
    }));

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>{account.email}</Kicker>
          <h1>Settings</h1>
        </div>
      </div>
      <div className="settings">
        <form className="panel" onSubmit={(e) => void save(e)} noValidate aria-labelledby="profile-h">
          <h2 id="profile-h">{isVendor ? 'Your shop' : 'Your details'}</h2>
          <TextInput label="Your name" autoComplete="name" value={form.fullName} onChange={(e) => setForm({ ...form, fullName: e.target.value })} error={errors.fullName} />
          <TextInput label="Company" autoComplete="organization" value={form.company} onChange={(e) => setForm({ ...form, company: e.target.value })} error={errors.company} />
          <TextInput label="Phone" type="tel" autoComplete="tel" value={form.phone} onChange={(e) => setForm({ ...form, phone: e.target.value })} error={errors.phone} />
          {isVendor && (
            <VendorFields value={form.vendor} errors={errors} onToggle={toggle} onChange={(k, v) => setForm({ ...form, vendor: { ...form.vendor, [k]: v } })} />
          )}
          {note !== null && <Notice tone={note.ok ? 'ok' : 'bad'}>{note.text}</Notice>}
          <Button type="submit" busy={busy}>
            Save
          </Button>
        </form>
        <ChangePassword />
      </div>
    </>
  );
}

function ChangePassword() {
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [confirm, setConfirm] = useState('');
  const [errors, setErrors] = useState<Errors>({});
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found: Errors = {};
    if (current === '') found.currentPassword = 'Enter your current password.';
    const pw = validatePassword(next);
    if (pw !== null) found.newPassword = pw;
    else if (confirm !== next) found.confirm = 'The passwords do not match.';
    setErrors(found);
    setNote(null);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      await api.post('/api/me/password', { currentPassword: current, newPassword: next });
      setCurrent('');
      setNext('');
      setConfirm('');
      setNote({ ok: true, text: 'Password changed. Your other devices were signed out.' });
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setNote({ ok: false, text: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="panel" onSubmit={(e) => void submit(e)} noValidate aria-labelledby="pw-h">
      <h2 id="pw-h">Password</h2>
      <TextInput label="Current password" type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} error={errors.currentPassword} />
      <TextInput
        label="New password"
        type="password"
        autoComplete="new-password"
        hint={`At least ${PASSWORD_MIN} characters.`}
        value={next}
        onChange={(e) => setNext(e.target.value)}
        error={errors.newPassword}
      />
      <TextInput label="New password again" type="password" autoComplete="new-password" value={confirm} onChange={(e) => setConfirm(e.target.value)} error={errors.confirm} />
      {note !== null && <Notice tone={note.ok ? 'ok' : 'bad'}>{note.text}</Notice>}
      <Button type="submit" busy={busy}>
        Change password
      </Button>
    </form>
  );
}
