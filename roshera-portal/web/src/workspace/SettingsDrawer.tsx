import { useEffect, useRef, useState, type FormEvent } from 'react';
import { api, ApiError, errorMessage } from '../api';
import { Button, Notice, TextInput } from '../components/ui';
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
import { VendorFields } from '../pages/auth';

/**
 * Settings, as a panel over the workspace: what stays on screen behind it is the work. Escape, the
 * close button or a click outside closes it, and focus returns to where it was.
 */
export function SettingsDrawer({ onClose }: { onClose(): void }) {
  const account = useAccount();
  const panel = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    panel.current?.querySelector<HTMLElement>('h2')?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onCloseRef.current();
        return;
      }
      // Keep Tab inside the panel while it is open.
      if (e.key !== 'Tab' || panel.current === null) return;
      const focusable = Array.from(
        panel.current.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], [tabindex]:not([tabindex="-1"])'),
      ).filter((el) => !el.hasAttribute('disabled'));
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      if (first === undefined || last === undefined) return;
      if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      before?.focus();
    };
  }, []);

  return (
    <div className="drawer-wrap">
      <div className="drawer-scrim" onClick={onClose} aria-hidden="true" />
      <div className="drawer" role="dialog" aria-modal="true" aria-labelledby="settings-h" ref={panel}>
        <div className="drawer-head">
          <div>
            <h2 id="settings-h" tabIndex={-1}>
              Settings
            </h2>
            <p className="muted small">{account.email}</p>
          </div>
          <button type="button" className="bar-btn" onClick={onClose}>
            Close
          </button>
        </div>
        <div className="drawer-body">
          <ProfileForm />
          <ChangePassword />
        </div>
      </div>
    </div>
  );
}

function ProfileForm() {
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
    <form className="drawer-section" onSubmit={(e) => void save(e)} noValidate aria-labelledby="profile-h">
      <h3 id="profile-h">{isVendor ? 'Your shop' : 'Your details'}</h3>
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
    <form className="drawer-section" onSubmit={(e) => void submit(e)} noValidate aria-labelledby="pw-h">
      <h3 id="pw-h">Password</h3>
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
